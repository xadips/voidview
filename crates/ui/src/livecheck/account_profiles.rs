use super::{Check, Spec};
pub(super) const SPEC: Spec = Spec {
    name: "account-profiles",
    title: "LIVE CHECK: ACCOUNT PROFILES",
    intro: "Follow the CLI help. Leave notes blank and never record account details.",
    checks: &CHECKS,
};
const CHECKS: [Check; 4] = [
    Check {
        id: "profile_switch",
        title: "Switch accounts",
        hint: "Verify A → B → A switches data and retains each account independently.",
    },
    Check {
        id: "profile_offline",
        title: "Sign out and restart",
        hint: "Check saved profiles are selectable read-only while offline after signout and restart.",
    },
    Check {
        id: "profile_transfer",
        title: "Pending transfer",
        hint: "Change accounts while a file dialog is open and verify its selection cannot affect the new account.",
    },
    Check {
        id: "profile_layout",
        title: "Minimum window",
        hint: "Check status and profile controls at 900 by 560 with keyboard navigation.",
    },
];
