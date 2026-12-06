//! Native UI live checks and their privacy-preserving result file.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::renderer::Selection;

mod kde_capture;
mod wayland;

pub const SCHEMA: u32 = 2;
pub const SLINT_VERSION: &str = "1.19.0";
const MAX_REFLOW_READINGS: usize = 200;

pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
}

/// Which live check runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// Text sharpness, reflow, page navigation and window controls.
    #[default]
    Shell,
    /// Navigation rail behavior.
    NavRail,
    /// Native collection scrolling and cached artwork.
    Collection,
    Selling,
    /// Native owned Rivens and filters.
    Rivens,
    /// Native app-hosted cycle comparison and dismissal.
    RivenOverlay,
    /// Native linked-account Market controls.
    Market,
    /// Native desktop services and window recovery.
    Desktop,
    DatasetFreshness,
    CollectionProgress,
    Foundry,
    RelicBrowser,
    Arbitrations,
    DesktopPolish,
    OverlayScan,
    KdeCapture,
    WaylandCompositors,
}

impl CheckKind {
    pub const ALL: [Self; 17] = [
        Self::Shell,
        Self::NavRail,
        Self::Collection,
        Self::Selling,
        Self::Rivens,
        Self::RivenOverlay,
        Self::Market,
        Self::Desktop,
        Self::DatasetFreshness,
        Self::CollectionProgress,
        Self::Foundry,
        Self::RelicBrowser,
        Self::Arbitrations,
        Self::DesktopPolish,
        Self::OverlayScan,
        Self::KdeCapture,
        Self::WaylandCompositors,
    ];

    /// The argument and result-file name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::NavRail => "nav-rail",
            Self::Collection => "collection",
            Self::Selling => "selling",
            Self::Rivens => "rivens",
            Self::RivenOverlay => "riven-overlay",
            Self::Market => "market",
            Self::Desktop => "desktop",
            Self::DatasetFreshness => "dataset-freshness",
            Self::CollectionProgress => "collection-progress",
            Self::Foundry => "foundry",
            Self::RelicBrowser => "relic-browser",
            Self::Arbitrations => "arbitrations",
            Self::DesktopPolish => "desktop-polish",
            Self::OverlayScan => "overlay-scan",
            Self::KdeCapture => "kde-capture",
            Self::WaylandCompositors => "wayland-compositors",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Shell => "LIVE CHECK: SHELL",
            Self::NavRail => "LIVE CHECK: NAVIGATION RAIL",
            Self::Collection => "LIVE CHECK: COLLECTION",
            Self::Selling => "LIVE CHECK: SELLING",
            Self::Rivens => "LIVE CHECK: RIVENS",
            Self::RivenOverlay => "LIVE CHECK: RIVEN OVERLAY",
            Self::Market => "LIVE CHECK: MARKET",
            Self::Desktop => "LIVE CHECK: DESKTOP",
            Self::DatasetFreshness => "LIVE CHECK: DATASET FRESHNESS",
            Self::CollectionProgress => "LIVE CHECK: COLLECTION PROGRESS",
            Self::Foundry => "LIVE CHECK: FOUNDRY",
            Self::RelicBrowser => "LIVE CHECK: RELIC BROWSER",
            Self::Arbitrations => "LIVE CHECK: ARBITRATIONS",
            Self::DesktopPolish => "LIVE CHECK: DESKTOP POLISH",
            Self::OverlayScan => "LIVE CHECK: SCREEN SCAN",
            Self::KdeCapture => "LIVE CHECK: KDE WINDOW CAPTURE",
            Self::WaylandCompositors => "LIVE CHECK: WAYLAND GAME CAPTURE",
        }
    }

    pub fn intro(self) -> &'static str {
        match self {
            Self::Shell => "",
            Self::DesktopPolish => {
                "Follow the desktop polish steps in CLI help. Mark unavailable evidence UNVERIFIED."
            }
            Self::OverlayScan => {
                "Scan each available screen and compare the overlay with the game. Mark unavailable screens UNVERIFIED."
            }
            Self::KdeCapture => {
                "Follow the KDE capture steps in CLI help. Mark unavailable evidence UNVERIFIED."
            }
            Self::WaylandCompositors => {
                "Follow the steps for your compositor in CLI help. Mark unavailable evidence UNVERIFIED."
            }
            Self::Arbitrations => {
                "Compare the schedule with Orbiter Navigation. Mark unavailable evidence UNVERIFIED and leave notes blank."
            }
            Self::Foundry => {
                "Compare the Foundry recipes and holdings with the game. Mark unavailable evidence UNVERIFIED."
            }
            Self::CollectionProgress => {
                "Follow the Collection progress steps in the CLI help. Mark unavailable evidence UNVERIFIED."
            }
            Self::RelicBrowser => {
                "Follow the Relics Browse steps in the CLI help. Mark unavailable evidence UNVERIFIED and leave notes blank."
            }
            Self::DatasetFreshness => {
                "Follow the dataset freshness steps in the CLI help. Mark unavailable evidence UNVERIFIED."
            }
            Self::Desktop => {
                "Follow the desktop steps in --help. Leave personal information out of notes."
            }
            Self::RivenOverlay => {
                "Follow the Riven overlay steps in --help. Mark unavailable evidence UNVERIFIED and leave notes blank."
            }
            Self::Rivens => {
                "Compare owned Rivens with the game. Mark unavailable evidence UNVERIFIED and leave notes blank."
            }
            Self::Selling => {
                "Use Market → Inventory signed out after a live Full inventory read. Mark unavailable evidence UNVERIFIED; avoid personal information in notes."
            }
            Self::Market => {
                "Use Market → My orders with your account and a live inventory. See --help for steps. Never include credentials, account names or order details in notes."
            }
            Self::Collection => {
                "Use COLLECTION for both passes, then return here to record the offline result. See --help for the exact steps. Avoid personal information in notes."
            }
            Self::NavRail => {
                "The rail on the left is what is being checked. Work through the list below, at scale 1.0 and again at 1.6 (steps in --help). The LIVE CHECK entry at the bottom of the rail brings you back here."
            }
        }
    }

    pub fn has_probes(self) -> bool {
        self == Self::Shell
    }

    pub fn checks(self) -> &'static [Check] {
        match self {
            Self::Shell => &CHECKS,
            Self::NavRail => &NAV_RAIL_CHECKS,
            Self::Collection => &COLLECTION_CHECKS,
            Self::Selling => &SELLING_CHECKS,
            Self::Rivens => &RIVENS_CHECKS,
            Self::RivenOverlay => &RIVEN_OVERLAY_CHECKS,
            Self::Market => &MARKET_CHECKS,
            Self::Desktop => &DESKTOP_CHECKS,
            Self::DatasetFreshness => &DATASET_CHECKS,
            Self::CollectionProgress => &COLLECTION_PROGRESS_CHECKS,
            Self::Foundry => &FOUNDRY_CHECKS,
            Self::RelicBrowser => &RELIC_BROWSER_CHECKS,
            Self::Arbitrations => &ARBITRATIONS_CHECKS,
            Self::DesktopPolish => &DESKTOP_POLISH_CHECKS,
            Self::OverlayScan => &wayland::OVERLAY_SCAN,
            Self::KdeCapture => &kde_capture::CHECKS,
            Self::WaylandCompositors => &wayland::COMPOSITORS,
        }
    }
}

pub const DESKTOP_POLISH_CHECKS: [Check; 5] = [
    Check {
        id: "dashboard_layout",
        title: "Timers and Settings layout",
        hint: "Check Timers and Diagnostics readability at a wide size and 900×560. Expand and minimize groups and use the keyboard. In Settings check grouped controls, the draggable scrollbar, and Auto, Spacious and Compact density across views and after a restart.",
    },
    Check {
        id: "timer_activities",
        title: "Fissures and invasions",
        hint: "Compare fissure tabs, timers, invasion progress and both rewards with Navigation. Try the tabs with the keyboard and after minimizing. Mark UNVERIFIED if the activities are unavailable.",
    },
    Check {
        id: "arbitration_filters",
        title: "Arbitration tier filters",
        hint: "Select S and A together, then Unrated. Check current, upcoming and past rotations.",
    },
    Check {
        id: "companion_rivens",
        title: "Companion Riven lookup",
        hint: "Use Companion mode, refresh public Riven data and search the community weapon builds. Open Settings from the page.",
    },
    Check {
        id: "overlay_preferences",
        title: "Overlay settings",
        hint: "Independently switch each overlay feature, check its visibility and confirm the choices survive relaunch. Mark UNVERIFIED if overlay evidence is unavailable.",
    },
];

const ARBITRATIONS_CHECKS: [Check; 2] = [
    Check {
        id: "arbitrations_current",
        title: "Current rotation and countdown",
        hint: "Compare the current rotation with Orbiter Navigation and the countdown with the next UTC hour. Mark UNVERIFIED if Arbitrations are unavailable.",
    },
    Check {
        id: "arbitrations_schedule",
        title: "Scheduled rotations and tier filters",
        hint: "Check upcoming and past scheduled ordering, page controls and tier filters including Unrated. Leave notes blank.",
    },
];

pub const RELIC_BROWSER_CHECKS: [Check; 3] = [
    Check {
        id: "relic_browser_catalog",
        title: "Catalogue and search",
        hint: "Search for a relic and a reward in Browse. Compare the relic artwork and every listed reward with the game. Open Planner and return to Browse.",
    },
    Check {
        id: "relic_browser_ownership",
        title: "Owned counts and access",
        hint: "Refresh inventory in Full, compare counts with the game, then select Companion and check that live counts are withdrawn.",
    },
    Check {
        id: "relic_browser_layout",
        title: "Card layout and navigation",
        hint: "At minimum and wide window sizes, check cards, paging, search, keyboard navigation and the Planner tab. Mark unavailable evidence UNVERIFIED.",
    },
];

pub const COLLECTION_PROGRESS_CHECKS: [Check; 2] = [
    Check {
        id: "collection_progress",
        title: "Category ownership and Mastery",
        hint: "Compare category totals and unknown coverage with the checklist. Change search, category and page; check totals stay unchanged.",
    },
    Check {
        id: "collection_progress_evidence",
        title: "Live and saved evidence",
        hint: "After a Full inventory refresh check live evidence, then downgrade to Companion and verify live counts are withdrawn. Mark unavailable evidence UNVERIFIED.",
    },
];

pub const DATASET_CHECKS: [Check; 2] = [
    Check {
        id: "dataset_sources",
        title: "Dataset sources and timestamps",
        hint: "Open Diagnostics and check all six dataset sources, attempts, successes and available coverage. Refresh item data and compare the updated rows.",
    },
    Check {
        id: "dataset_cached",
        title: "Cached data and refresh status",
        hint: "Inspect the retained and unavailable states when a source is unavailable. Mark UNVERIFIED if no source fails during this run.",
    },
];

pub const DESKTOP_CHECKS: [Check; 4] = [
    Check {
        id: "tray",
        title: "Tray and window recovery",
        hint: "Minimize to the tray; activate the icon and Show menu item. Hide again and stop the tray host; the window reappears.",
    },
    Check {
        id: "actions",
        title: "Forwarded actions",
        hint: "Use the CLI show and notify actions with this same profile. Check the window and notification.",
    },
    Check {
        id: "shortcuts",
        title: "Shortcut portal",
        hint: "Invoke the shortcuts action and configure the portal; confirm the displayed trigger restores the window. Mark UNVERIFIED if unavailable.",
    },
    Check {
        id: "quit",
        title: "Tray quit",
        hint: "Save this result, then choose Quit from the tray menu.",
    },
];

pub const RIVEN_OVERLAY_CHECKS: [Check; 6] = [
    Check {
        id: "riven_current",
        title: "Already selected Riven",
        hint: "With a Riven already open in the cycle screen, use Scan Screen. Compare the single roll and available grades with the game.",
    },
    Check {
        id: "riven_comparison",
        title: "Cycle comparison",
        hint: "Compare both rolls and available grades with the game. Try both selections; unknown grades must remain unknown.",
    },
    Check {
        id: "riven_clear",
        title: "Dismissal and access",
        hint: "Confirm the comparison clears after leaving and after downgrading access. Restore your previous mode.",
    },
    Check {
        id: "riven_markers",
        title: "Comparison timing",
        hint: "Observe whether the comparison appears promptly after the cycle prompt and remains correct while selecting either roll. Mark FAIL if a valid attempted cycle does not show the comparison; use UNVERIFIED only if you cannot attempt it.",
    },
    Check {
        id: "riven_chat_auto",
        title: "Automatic chat-linked Riven preview",
        hint: "With Overlay or Full access, the Riven overlay enabled and realtime Proton logging, open an unveiled Riven link without Scan Screen. Compare the automatic title and stats, close it and open another link, then confirm ordinary non-Riven links produce no overlay. Mark FAIL if a valid attempted link fails; use UNVERIFIED when evidence is unavailable.",
    },
    Check {
        id: "riven_chat_preview",
        title: "Chat-linked Riven preview",
        hint: "Open a Riven linked in chat and use Scan Screen. Compare its full title, printed stats, recognized rank and available grades. Confirm the reading remains steady. Open a different Riven link and confirm the preview changes, then close it and confirm the overlay clears. Use UNVERIFIED if links are unavailable.",
    },
];

pub const RIVENS_CHECKS: [Check; 3] = [
    Check {
        id: "rivens_owned",
        title: "Owned Rivens and grades",
        hint: "Compare a suitable unveiled Riven's weapon, any displayed affix, mod rank, polarity and stats with the game. Check the equal-sized positive and negative rows, grades, roll markers and any community verdict. Higher-quality rolls sit farther right. Mark UNVERIFIED without a suitable item; leave notes blank.",
    },
    Check {
        id: "rivens_layout",
        title: "Owned Riven layout",
        hint: "In Settings select Auto, Spacious and Compact density. Check the owned cards in a wide window and at 900×560, including scale 1.6. Resize between widths, check wrapped text, keyboard controls and filters, and restart to verify the selection persists. Mark UNVERIFIED without enough owned Rivens; leave notes blank.",
    },
    Check {
        id: "rivens_filters",
        title: "Riven filters and access",
        hint: "Search by weapon, change minimum grade and clear both. Check keyboard access and known empty results. Switch away and downgrade access, then confirm owned data is withdrawn. Mark UNVERIFIED when unavailable; leave notes blank.",
    },
];

pub const MARKET_CHECKS: [Check; 4] = [
    Check {
        id: "market_link",
        title: "Account link and storage",
        hint: "Link the account, check storage and refresh orders. Sign out and confirm the signed-out state. Do not enter credentials in notes.",
    },
    Check {
        id: "market_orders",
        title: "Orders and confirmation",
        hint: "If willing, create, update and remove a temporary sell order; confirm the remove prompt and verify no test order remains. Otherwise mark UNVERIFIED.",
    },
    Check {
        id: "market_presence",
        title: "Presence controls",
        hint: "Set online and offline and check confirmation. With the game running, try follow game. Mark UNVERIFIED if the service cannot be reached.",
    },
    Check {
        id: "market_layout",
        title: "Market layout and input",
        hint: "At narrow and wide sizes, scroll My orders and use its keyboard search, categories, filters and sort. Open Compare on an order and verify focus returns. Verify secret fields are masked.",
    },
];

pub const SELLING_CHECKS: [Check; 4] = [
    Check {
        id: "selling_signed_out",
        title: "Public listings while signed out",
        hint: "Refresh the item list and inventory in Market → Inventory while signed out. Confirm listing and inventory availability are distinct.",
    },
    Check {
        id: "selling_duplicates_ranks",
        title: "Duplicates and rank estimates",
        hint: "Use Duplicates only and Highest platinum. Find an item with spare and fully equipped copies at different ranks. Confirm each rank's estimate in Any state and Equipped, respectively. Try rank and minimum platinum filters, then clear the filters. Mark UNVERIFIED without suitable copies.",
    },
    Check {
        id: "selling_tracked_set",
        title: "Tracked incomplete set",
        hint: "Open Sets, then Details on a tracked set and check its label and explanation. Mark UNVERIFIED if no suitable set is held.",
    },
    Check {
        id: "selling_layout",
        title: "Selling layout and keyboard",
        hint: "At minimum window size and at scale 1.6, check controls and rows. Tab to Duplicates only and Filters, use Space or Enter, and clear active filters by keyboard.",
    },
];

pub const FOUNDRY_CHECKS: [Check; 4] = [
    Check {
        id: "foundry_cards",
        title: "Foundry cards and inventory",
        hint: "With live Full inventory, compare Warframe and weapon requirements, held parts and missing materials with the game. Search by item and switch categories. In Companion check holdings are unknown.",
    },
    Check {
        id: "foundry_tree",
        title: "Nested crafting tree",
        hint: "Open a Warframe and expand a component, then inspect a weapon using another weapon. Compare blueprints, quantities and pending builds. Mark unavailable examples UNVERIFIED.",
    },
    Check {
        id: "foundry_wiki",
        title: "Missing ingredient Wiki links",
        hint: "With live Full inventory, open a recipe with a confirmed shortage and activate Open in Wiki by keyboard. Check an equipment component opens its owner page and a missing material such as Axidrol Alloy opens its article where available. In Companion verify unknown holdings have no action. Mark unavailable examples UNVERIFIED.",
    },
    Check {
        id: "foundry_layout",
        title: "Layout and keyboard",
        hint: "At 900 by 560 and scale 1.6, check Foundry navigation and expanded trees. In Collection check centered art, borders, category tabs and independent Ownership and Mastery controls with mouse and keyboard.",
    },
];

pub const COLLECTION_CHECKS: [Check; 7] = [
    Check {
        id: "collection_scroll",
        title: "Collection scroll, resize and filters",
        hint: "With a saved inventory online, scroll, resize, search, change filters and pages. Cards and labels remain aligned and the window responds.",
    },
    Check {
        id: "collection_offline",
        title: "Artwork survives an offline reopen",
        hint: "After warming visible rows online and restarting offline with the same cache, previously loaded art returns; missing art remains a harmless placeholder.",
    },
    Check {
        id: "collection_helper",
        title: "Mastery Helper live evidence",
        hint: "After a live Full inventory refresh, compare Suggestions and Platinum with owned, missing and Foundry gear. Search, change category, progress, availability and sort, then check pages. Compare earned rank, remaining Mastery and any rank-40 cap and Forma split with the game. Check partial costs and unknown stock labels. Mark UNVERIFIED when evidence is unavailable. Leave notes blank.",
    },
    Check {
        id: "collection_helper_relics",
        title: "Owned relic routes for mastery",
        hint: "In MASTERY HELPER, open a part's relic badge and compare its total, listed refinements and counts with the game. Select a relic and confirm Browse highlights the same one; return and check the item and search. Open its Foundry recipe where available. Check keyboard and partial evidence; switch to Companion and confirm live counts withdraw. Mark unavailable cases UNVERIFIED and leave notes blank.",
    },
    Check {
        id: "collection_helper_layout",
        title: "Mastery Helper cards and layout",
        hint: "Check item and part artwork, quantities and status markers for Akbolto Prime or Afuris Prime. Compare an earned rank and a rank-40 Forma cap where available. Expand parts and details with keyboard. Check wide and 900 by 560 at scales 1.0 and 1.6. Switch to Companion and confirm live holdings withdraw. Mark unavailable cases UNVERIFIED.",
    },
    Check {
        id: "collection_helper_prices",
        title: "Mastery Helper online part prices",
        hint: "Sort by Missing parts cost before opening cards. Compare cached estimates with missing tradable parts and owned or pending quantities, including a two-copy requirement where available. Open a part and confirm the ranking stays stable; compare its live PC, crossplay-off quote with warframe.market sellers, including minimum lot, stock and age. Check the separate whole-set quote, no-ask and unavailable or stale states where observable, and that closing the Helper stops loading. Mark UNVERIFIED if comparison is unavailable; do not put item names, quantities or prices in notes.",
    },
    Check {
        id: "collection_mastery",
        title: "Mastery checklist reflects available evidence",
        hint: "In COLLECTION, combine Unowned + Mastered and Owned + Unmastered. Verify unowned art, separate mastered marks, and that the Helminth system entry is absent from Warframes. Mark UNVERIFIED if Full access, live inventory or item data is unavailable.",
    },
];

pub const NAV_RAIL_CHECKS: [Check; 6] = [
    Check {
        id: "rail_pages",
        title: "Every rail entry switches its page",
        hint: "Click COLLECTION, REWARDS, MARKET, RIVENS, RELICS, TIMERS, SETTINGS and DIAGNOSTICS in turn. The page title beside the rail must match the entry each time. The LIVE CHECK entry brings this page back.",
    },
    Check {
        id: "rail_pill_hover",
        title: "The active pill and the hover fill show",
        hint: "The current entry is a filled light pill with dark icon and label; no other entry is. Moving the pointer over another entry gives it a faint fill that goes when the pointer leaves.",
    },
    Check {
        id: "rail_sharp_1_0",
        title: "Labels, icons and pills are sharp at scale 1.0",
        hint: "Monitor at scale 1.0 (the header reads scale 1.00). Every label has even, crisp strokes; each icon's lines are even; the pill edges and the line between the rail and the page are clean, with no soft or doubled edge.",
    },
    Check {
        id: "rail_sharp_1_6",
        title: "Labels, icons and pills are sharp at scale 1.6",
        hint: "Monitor at scale 1.6, without restarting the window (the header reads scale 1.60). The same look at every entry, including the one that is current.",
    },
    Check {
        id: "rail_keyboard",
        title: "Keyboard navigation works",
        hint: "Click an entry, then press Down: the rail has the focus and the current entry carries a gold ring. Down and Up move to the next and previous page and switch it at once; Home and End jump to the first and last. Tab leaves the rail for the page (the LIVE CHECK page's fields), Shift+Tab comes back.",
    },
    Check {
        id: "window_chrome",
        title: "The title bar and window controls are unchanged",
        hint: "Move the window by the title bar, resize from an edge and a corner, maximize and restore, close with the X.",
    },
];

pub const CHECKS: [Check; 6] = [
    Check {
        id: "renderer_wgpu",
        title: "FemtoVG on wgpu is the renderer",
        hint: "The header above and DIAGNOSTICS must name FemtoVG on wgpu with your Vulkan adapter. If the software renderer ran, put the fallback reason in the notes and mark FAIL.",
    },
    Check {
        id: "text_sharp_1_0",
        title: "Text is sharp at scale 1.0",
        hint: "Monitor at scale 1.0 (header reads scale 1.00). In the sharpness board the right column and every OFFSET row on the right must have even, crisp strokes.",
    },
    Check {
        id: "text_sharp_1_6",
        title: "Text is sharp at scale 1.6",
        hint: "Monitor at scale 1.6, no restart (header reads scale 1.60). Same comparison; the left column may smear, the right one must not. Check the title bar, the navigation rail and the footer too.",
    },
    Check {
        id: "reflow_immediate",
        title: "Wrapped text reflows at once",
        hint: "Press the LENGTHEN THE PARAGRAPH button (it then reads SHORTEN THE PARAGRAPH) 5 times at each scale. The paragraph changes height immediately and the gold bar follows it, with no click or typing elsewhere.",
    },
    Check {
        id: "pages_live",
        title: "Every page shows live slices",
        hint: "With --fake, visit each destination and check Settings and Diagnostics. In a live Orbiter session, compare a current Void Fissure with Navigation. Test Timers scrolling with Up, Down, Home and End, countdown updates, and navigation to Rewards and back.",
    },
    Check {
        id: "window_controls",
        title: "Frameless window works",
        hint: "Move by the title bar, resize from every edge and corner, maximize and restore, then close with the X. Use --live-check desktop to test minimize to the tray on Hyprland.",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Untested,
    Pass,
    Fail,
    Unverified,
}

impl CheckStatus {
    /// The `status` int of `CheckItem` in `ui/data.slint`.
    pub fn from_ui(value: i32) -> Self {
        match value {
            1 => Self::Pass,
            2 => Self::Fail,
            3 => Self::Unverified,
            _ => Self::Untested,
        }
    }

    pub fn to_ui(self) -> i32 {
        match self {
            Self::Untested => 0,
            Self::Pass => 1,
            Self::Fail => 2,
            Self::Unverified => 3,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub status: CheckStatus,
    pub notes: String,
}

/// One reading of the REFLOW paragraph after a layout: its height and the gap between its bottom
/// and the bar below it. The gap is the layout's 4 px spacing unless a height is stale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct ReflowReading {
    pub long_text: bool,
    pub height: f32,
    pub gap: f32,
    pub scale: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionInfo {
    pub wayland: bool,
    pub x11: bool,
    pub desktop: Option<String>,
    pub build_profile: &'static str,
}

/// Keeps a desktop name like "Hyprland" and drops anything that is not a plain token.
pub fn sanitize_token(value: &str) -> Option<String> {
    let ok = !value.is_empty()
        && value.len() <= 32
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'));
    ok.then(|| value.to_string())
}

impl SessionInfo {
    pub fn from_env() -> Self {
        Self {
            wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
            x11: std::env::var_os("DISPLAY").is_some(),
            desktop: std::env::var("XDG_CURRENT_DESKTOP")
                .ok()
                .and_then(|d| sanitize_token(&d)),
            build_profile: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifierState {
    Pending,
    Supported,
    Unsupported,
    Error,
}

#[derive(Clone, Debug, Serialize)]
pub struct RendererReport {
    pub requested: Option<String>,
    pub selected: String,
    /// Why the first choice was not used, when it was not.
    pub fallback: Option<String>,
    pub rendering_notifier: NotifierState,
    /// From `RenderingState::RenderingSetup`, e.g. `WGPU30 Vulkan: <adapter>`.
    pub graphics_api: Option<String>,
}

impl RendererReport {
    pub fn new(
        selection: &Selection,
        notifier: NotifierState,
        graphics_api: Option<String>,
    ) -> Self {
        Self {
            requested: selection.requested.map(|r| r.cli_name().to_owned()),
            selected: selection.selected.cli_name().to_owned(),
            fallback: selection.fallback.clone(),
            rendering_notifier: notifier,
            graphics_api,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DisplayInfo {
    pub scale_factor: Option<f32>,
    pub scale_factors_seen: Vec<f32>,
    pub physical_size: Option<[u32; 2]>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveResult {
    /// `CheckKind::name`.
    pub check: &'static str,
    pub schema: u32,
    pub finished_unix: u64,
    pub finished_utc: String,
    pub ui_version: &'static str,
    pub slint_version: &'static str,
    pub fake_session: bool,
    pub session: SessionInfo,
    pub renderer: RendererReport,
    pub display: DisplayInfo,
    pub reflow_toggles: usize,
    pub reflow_readings: Vec<ReflowReading>,
    /// The most recent readings are kept when there are more than 200.
    pub reflow_readings_truncated: bool,
    /// The pages shown after the first, by their `--page` name (`live_check` for the check's own
    /// page), in order, newest last; at most 200, a page shown twice in a row counted once.
    pub pages_visited: Vec<String>,
    pub checklist: Vec<CheckEntry>,
    pub method: Vec<&'static str>,
}

pub const METHOD: [&str; 4] = [
    "reflow_readings: after each layout of the LIVE CHECK page, the wrapped paragraph's laid-out height and the gap between its bottom and the bar below; a gap other than 4 px means a stale height",
    "scale_factors_seen: the window's scale factor each time it changed, in order (Slint's `1px / 1phx`)",
    "graphics_api: what the rendering notifier's RenderingSetup reported; the software renderer has no notifier",
    "pages_visited: every page the window switched to after it opened, from a click or key on the rail; the nav-rail check expects all eight pages",
];

const MAX_PAGES_VISITED: usize = 200;

#[derive(Clone, Debug)]
pub struct Recorder {
    pub kind: CheckKind,
    pub pages_visited: Vec<String>,
    pub statuses: Vec<CheckStatus>,
    pub notes: Vec<String>,
    pub scales: Vec<f32>,
    pub readings: Vec<ReflowReading>,
    pub toggles: usize,
}

impl Recorder {
    pub fn new() -> Self {
        Self::for_kind(CheckKind::Shell)
    }

    pub fn for_kind(kind: CheckKind) -> Self {
        let count = kind.checks().len();
        Self {
            kind,
            pages_visited: Vec::new(),
            statuses: vec![CheckStatus::Untested; count],
            notes: vec![String::new(); count],
            scales: Vec::new(),
            readings: Vec::new(),
            toggles: 0,
        }
    }

    pub fn set_status(&mut self, row: usize, status: CheckStatus) {
        if let Some(slot) = self.statuses.get_mut(row) {
            *slot = status;
        }
    }

    pub fn set_notes(&mut self, row: usize, notes: &str) {
        if let Some(slot) = self.notes.get_mut(row) {
            *slot = notes.to_owned();
        }
    }

    pub fn note_scale(&mut self, scale: f32) {
        if scale.is_finite()
            && scale > 0.0
            && self
                .scales
                .last()
                .is_none_or(|last| (last - scale).abs() > 1e-4)
        {
            self.scales.push(scale);
        }
    }

    /// Records the page now on show (a name from `Page::slug`, or `live_check`), once per change.
    pub fn note_page(&mut self, name: &str) {
        if self.pages_visited.last().is_none_or(|last| last != name) {
            self.pages_visited.push(name.to_owned());
        }
    }

    pub fn note_reading(&mut self, reading: ReflowReading) {
        if self.readings.last() != Some(&reading) {
            self.readings.push(reading);
        }
    }

    pub fn finish(
        &self,
        now: SystemTime,
        fake_session: bool,
        renderer: RendererReport,
        display: DisplayInfo,
    ) -> LiveResult {
        let unix = now
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let truncated = self.readings.len() > MAX_REFLOW_READINGS;
        let readings =
            self.readings[self.readings.len().saturating_sub(MAX_REFLOW_READINGS)..].to_vec();
        LiveResult {
            check: self.kind.name(),
            schema: SCHEMA,
            finished_unix: unix,
            finished_utc: utc_rfc3339(unix),
            ui_version: env!("CARGO_PKG_VERSION"),
            slint_version: SLINT_VERSION,
            fake_session,
            session: SessionInfo::from_env(),
            renderer,
            display: DisplayInfo {
                scale_factors_seen: self.scales.clone(),
                ..display
            },
            reflow_toggles: self.toggles,
            reflow_readings: readings,
            reflow_readings_truncated: truncated,
            pages_visited: self.pages_visited
                [self.pages_visited.len().saturating_sub(MAX_PAGES_VISITED)..]
                .to_vec(),
            checklist: self
                .kind
                .checks()
                .iter()
                .enumerate()
                .map(|(i, check)| CheckEntry {
                    id: check.id,
                    title: check.title,
                    status: self.statuses[i],
                    notes: if matches!(
                        self.kind,
                        CheckKind::DatasetFreshness
                            | CheckKind::CollectionProgress
                            | CheckKind::Foundry
                            | CheckKind::RelicBrowser
                            | CheckKind::Arbitrations
                            | CheckKind::DesktopPolish
                            | CheckKind::OverlayScan
                            | CheckKind::KdeCapture
                            | CheckKind::WaylandCompositors
                    ) {
                        String::new()
                    } else {
                        self.notes[i].clone()
                    },
                })
                .collect(),
            method: METHOD.to_vec(),
        }
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

pub fn default_result_path(paths: &platform::paths::Paths, unix: u64) -> PathBuf {
    default_result_path_for(CheckKind::Shell, paths, unix)
}

pub fn default_result_path_for(
    kind: CheckKind,
    paths: &platform::paths::Paths,
    unix: u64,
) -> PathBuf {
    paths
        .live_checks_dir()
        .join(format!("{}-{unix}.json", kind.name()))
}

pub fn write_result(path: &Path, result: &LiveResult) -> std::io::Result<()> {
    if path.file_name().is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid result path",
        ));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = serde_json::to_string_pretty(result).map_err(std::io::Error::other)?;
    text.push('\n');
    atomicwrites::AtomicFile::new(path, atomicwrites::AllowOverwrite)
        .write(|file| std::io::Write::write_all(file, text.as_bytes()))
        .map_err(Into::into)
}

pub fn utc_rfc3339(unix: u64) -> String {
    let Ok(seconds) = i64::try_from(unix) else {
        return "invalid-time".into();
    };
    let Ok(date) = time::OffsetDateTime::from_unix_timestamp(seconds) else {
        return "invalid-time".into();
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        date.year(),
        u8::from(date.month()),
        date.day(),
        date.hour(),
        date.minute(),
        date.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::Renderer;

    fn report() -> RendererReport {
        RendererReport::new(
            &Selection {
                requested: None,
                selected: Renderer::Software,
                fallback: Some("femtovg-wgpu: no adapter".into()),
            },
            NotifierState::Unsupported,
            None,
        )
    }

    #[test]
    fn desktop_token_sanitising() {
        assert_eq!(sanitize_token("Hyprland").as_deref(), Some("Hyprland"));
        assert_eq!(sanitize_token("/home/x"), None);
        assert_eq!(sanitize_token(""), None);
        assert_eq!(sanitize_token(&"a".repeat(33)), None);
    }

    #[test]
    fn collection_progress_result_discards_notes() {
        let mut recorder = Recorder::for_kind(CheckKind::CollectionProgress);
        recorder.set_status(0, CheckStatus::Pass);
        recorder.set_notes(0, "personal fixture text");
        let result = recorder.finish(UNIX_EPOCH, true, report(), DisplayInfo::default());
        assert_eq!(result.check, "collection-progress");
        assert_eq!(result.checklist[0].status, CheckStatus::Pass);
        assert!(result.checklist.iter().all(|entry| entry.notes.is_empty()));
    }

    #[test]
    fn result_file_has_answers_and_no_personal_data() {
        let mut recorder = Recorder::new();
        recorder.set_status(0, CheckStatus::Pass);
        recorder.set_status(2, CheckStatus::Fail);
        recorder.set_notes(2, "title bar smeared");
        recorder.set_status(99, CheckStatus::Pass);
        recorder.note_scale(1.6);
        recorder.toggles = 3;
        let result = recorder.finish(
            UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            true,
            report(),
            DisplayInfo {
                scale_factor: Some(1.6),
                scale_factors_seen: vec![],
                physical_size: Some([1600, 900]),
            },
        );
        assert_eq!(
            write_result(Path::new("/"), &result).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out").join("shell.json");
        write_result(&path, &result).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["check"], "shell");
        assert_eq!(json["schema"], 2);
        assert_eq!(json["finished_utc"], "2023-11-14T22:13:20Z");
        assert_eq!(json["slint_version"], "1.19.0");
        assert_eq!(json["fake_session"], true);
        assert_eq!(json["renderer"]["selected"], "software");
        assert_eq!(json["renderer"]["fallback"], "femtovg-wgpu: no adapter");
        assert_eq!(json["renderer"]["rendering_notifier"], "unsupported");
        assert!((json["display"]["scale_factors_seen"][0].as_f64().unwrap() - 1.6).abs() < 1e-6);
        assert_eq!(json["display"]["physical_size"][1], 900);
        assert_eq!(json["reflow_toggles"], 3);
        assert_eq!(json["checklist"][0]["id"], "renderer_wgpu");
        assert_eq!(json["checklist"][0]["status"], "pass");
        assert_eq!(json["checklist"][2]["status"], "fail");
        assert_eq!(json["checklist"][2]["notes"], "title bar smeared");
        assert_eq!(json["checklist"][1]["status"], "untested");
        assert_eq!(json["checklist"].as_array().unwrap().len(), CHECKS.len());
        if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok()) {
            assert!(!text.contains(&home), "no home path in the result file");
        }
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn only_the_newest_readings_are_kept() {
        let mut recorder = Recorder::new();
        for i in 0..250 {
            recorder.note_reading(ReflowReading {
                long_text: i % 2 == 0,
                height: i as f32,
                gap: 4.0,
                scale: 1.0,
            });
        }
        let result = recorder.finish(UNIX_EPOCH, false, report(), DisplayInfo::default());
        assert_eq!(result.reflow_readings.len(), MAX_REFLOW_READINGS);
        assert!(result.reflow_readings_truncated);
        assert_eq!(result.reflow_readings.last().unwrap().height, 249.0);
    }
}
