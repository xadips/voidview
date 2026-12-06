use super::Check;

pub(super) const COMPOSITORS: [Check; 4] = [
    Check {
        id: "window_source",
        title: "Game window source",
        hint: "Select Warframe in Settings on niri or GNOME. On Sway confirm capture starts without a picker.",
    },
    Check {
        id: "screen_scan",
        title: "Scan Screen",
        hint: "Scan a Ducat kiosk, relic reward or Riven cycle screen and compare the scan with the game.",
    },
    Check {
        id: "overlay_placement",
        title: "Overlay or placement status",
        hint: "Verify overlay alignment and focus withdrawal where placement is supported. Otherwise verify the placement status after a scan.",
    },
    Check {
        id: "source_lifecycle",
        title: "Close and reconnect",
        hint: "Close the game or end sharing, then reconnect after restarting the game. Confirm the old source is retired.",
    },
];

pub(super) const OVERLAY_SCAN: [Check; 4] = [
    Check {
        id: "scan_riven",
        title: "Riven screen",
        hint: "Open a Riven cycle screen or comparison, then use Scan Screen. Compare the displayed rolls and grades.",
    },
    Check {
        id: "scan_reward",
        title: "Relic rewards",
        hint: "On a two- or four-card reward screen, use Scan Screen. Compare all cards and prices. Three-card or unreadable counts remain unresolved.",
    },
    Check {
        id: "scan_kiosk",
        title: "Ducat kiosk",
        hint: "Set Interface to Full. At the Ducat kiosk, use Scan Screen. Check prices, scrolling and disappearance after closing the kiosk.",
    },
    Check {
        id: "scan_access",
        title: "Access and settings",
        hint: "Verify a disabled overlay stays hidden. Switch to Companion and confirm the result clears.",
    },
];
