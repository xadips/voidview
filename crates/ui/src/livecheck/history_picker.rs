use super::{Check, Spec};

pub(super) const SPEC: Spec = Spec {
    name: "history-picker",
    title: "LIVE CHECK: HISTORY PICKER",
    intro: "Follow the CLI help. Export requires a saved or live profile; import requires a live verified account. Use only your own export and leave notes blank.",
    checks: &CHECKS,
};

const CHECKS: [Check; 4] = [
    Check {
        id: "history_dialog",
        title: "Dialog ownership and cancellation",
        hint: "Check that open and save dialogs stay associated with Voidview. Cancel each and confirm no file or history changes.",
    },
    Check {
        id: "history_export",
        title: "CSV and JSON export",
        hint: "Export new CSV and JSON files. Select an existing file and confirm it is not overwritten.",
    },
    Check {
        id: "history_preview",
        title: "Import preview and cancellation",
        hint: "Choose your own JSON export, inspect the preview and cancel. Confirm no history changes.",
    },
    Check {
        id: "history_import",
        title: "Import own export",
        hint: "Import only your own JSON export and check the merge results. Leave notes blank.",
    },
];
