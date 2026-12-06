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
