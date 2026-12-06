use super::Check;

pub(super) const CHECKS: [Check; 4] = [
    Check {
        id: "kde_picker",
        title: "Warframe window selection",
        hint: "Connect from Settings and select the Warframe window in KDE's picker. Confirm startup and gameplay never open the picker.",
    },
    Check {
        id: "kde_scan",
        title: "Scan Screen",
        hint: "Scan a Riven cycle screen, Ducat kiosk or relic reward screen and compare the result.",
    },
    Check {
        id: "kde_automatic",
        title: "Automatic overlay and focus",
        hint: "Open the Ducat kiosk and check the automatic price overlay. Change focus and confirm the overlay disappears.",
    },
    Check {
        id: "kde_reconnect",
        title: "Window closure and reconnection",
        hint: "Close Warframe or stop sharing. Check Settings and Diagnostics, then reconnect from Settings.",
    },
];
