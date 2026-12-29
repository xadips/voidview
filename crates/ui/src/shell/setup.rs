use slint::ComponentHandle;
use std::rc::Rc;

use runtime::Slices;
use runtime::access::{AccessIntent, AccessMode};

use super::State;
use crate::{MainWindow, view};

#[derive(Clone, Copy, Default)]
pub(super) enum ResultTarget {
    #[default]
    None = 0,
    Mode = 1,
    Recheck = 2,
    Riven = 3,
    Kiosk = 4,
    Relic = 5,
    Mastery = 6,
    Capture = 7,
    Whisper = 8,
    TradeSale = 9,
}

fn mode_index(mode: AccessMode) -> i32 {
    match mode {
        AccessMode::Companion => 0,
        AccessMode::Overlay => 1,
        AccessMode::Full => 2,
    }
}

fn index_mode(index: i32) -> Option<AccessMode> {
    match index {
        0 => Some(AccessMode::Companion),
        1 => Some(AccessMode::Overlay),
        2 => Some(AccessMode::Full),
        _ => None,
    }
}

fn mode_review(selected: AccessMode, effective: AccessMode, configured: bool) -> String {
    let policy = selected.policy();
    let current = effective.policy();
    if !configured || selected == effective {
        let allowed = policy.observations();
        return if allowed.is_empty() {
            "Companion observes nothing in Warframe. Ownership, relic inventory and Riven holdings are hidden; prices and trading remain available.".into()
        } else {
            format!("{} allows: {}.", selected.as_str(), allowed.join(", "))
        };
    }
    if selected == AccessMode::Companion {
        return "Hides live game data, overlays, ownership, relic inventory and Riven holdings. Prices and trading remain available.".into();
    }
    if selected == AccessMode::Overlay && effective == AccessMode::Full {
        return "Switching to Overlay hides ownership, relic inventory and Riven holdings. Screen and log features remain available.".into();
    }
    let changed = policy.changed_observations(current);
    format!(
        "Proposed, not yet effective. New observation to grant: {}.",
        changed.join(", ")
    )
}

impl State {
    pub(super) fn refresh_setup(&self, ui: &MainWindow, slices: &Slices) {
        let selected = self.setup_selected.get().unwrap_or(slices.setup.mode);
        ui.set_setup_storage_clear_enabled(self.allow_storage_clear);
        ui.set_setup_selected(mode_index(selected));
        ui.set_setup_effective(mode_index(slices.setup.mode));
        ui.set_setup_configured(slices.setup.configured);
        ui.set_setup_mastery(slices.setup.preferences.mastery_marks);
        ui.set_setup_riven_overlay(slices.setup.preferences.riven_overlay);
        ui.set_setup_kiosk_overlay(slices.setup.preferences.kiosk_overlay);
        ui.set_setup_relic_overlay(slices.setup.preferences.relic_overlay);
        ui.set_setup_whisper_notifications(slices.setup.preferences.whisper_notifications);
        ui.set_setup_trade_sale_prompts(slices.setup.preferences.trade_sale_prompts);
        ui.set_setup_portal_available(slices.health.portal_capture.is_some());
        ui.set_setup_portal_status(
            slices
                .health
                .portal_capture
                .as_ref()
                .map(|h| h.message.clone())
                .unwrap_or_default()
                .into(),
        );
        ui.set_setup_busy(self.setup_pending.get().is_some());
        ui.set_setup_can_confirm(
            !slices.setup.configured
                || selected != slices.setup.mode
                || slices.setup.note.is_some(),
        );
        ui.set_setup_review(
            mode_review(selected, slices.setup.mode, slices.setup.configured).into(),
        );
        ui.set_setup_result_target(self.setup_result_target.get() as i32);
        ui.set_setup_result(self.setup_result.borrow().clone().into());
    }

    fn setup_dispatch(&self, intent: AccessIntent, label: &'static str, target: ResultTarget) {
        if self.setup_pending.get().is_some() {
            return;
        }
        let id = self.runtime.dispatch(intent);
        self.intents.borrow_mut().insert(id, label);
        self.setup_pending.set(Some(id));
        self.setup_result_target.set(target);
        *self.setup_result.borrow_mut() = format!("{label}: in progress");
        if let Some(ui) = self.ui.upgrade() {
            self.refresh(&ui, &[]);
        }
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_setup_clear_storage(move |kind| {
        let Some(state) = weak.upgrade() else { return };
        if !state.allow_storage_clear {
            return;
        }
        let selection = match kind {
            1 => crate::storage::ClearStorage::Data,
            2 => crate::storage::ClearStorage::Cache,
            _ => return,
        };
        state.clear_storage.set(Some(selection));
        if let Some(ui) = state.ui.upgrade() {
            super::clear_market_credentials(&ui);
            let _ = ui.hide();
        }
        let _ = slint::quit_event_loop();
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_select(move |index| {
        let Some(state) = weak.upgrade() else { return };
        if state.setup_pending.get().is_none()
            && let Some(mode) = index_mode(index)
        {
            state.setup_selected.set(Some(mode));
            state.setup_result.borrow_mut().clear();
            state.setup_result_target.set(ResultTarget::None);
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_confirm(move || {
        let Some(state) = weak.upgrade() else { return };
        if let Some(mode) = state.setup_selected.get() {
            state.setup_dispatch(
                AccessIntent::SetAccessMode(mode),
                "ACCESS MODE",
                ResultTarget::Mode,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_mastery_changed(move |on| {
        if let Some(state) = weak.upgrade()
            && state.slices.borrow().setup.configured
        {
            state.setup_dispatch(
                AccessIntent::SetMasteryMarks(on),
                "MASTERY MARKS",
                ResultTarget::Mastery,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_riven_overlay_changed(move |on| {
        if let Some(state) = weak.upgrade() {
            state.setup_dispatch(
                AccessIntent::SetRivenOverlay(on),
                "RIVEN OVERLAY",
                ResultTarget::Riven,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_kiosk_overlay_changed(move |on| {
        if let Some(state) = weak.upgrade() {
            state.setup_dispatch(
                AccessIntent::SetKioskOverlay(on),
                "DUCAT KIOSK",
                ResultTarget::Kiosk,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_relic_overlay_changed(move |on| {
        if let Some(state) = weak.upgrade() {
            state.setup_dispatch(
                AccessIntent::SetRelicOverlay(on),
                "RELIC REWARDS",
                ResultTarget::Relic,
            );
        }
    });
    wire_notifications(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_setup_authorize_capture(move || {
        if let Some(state) = weak.upgrade() {
            state.setup_dispatch(
                AccessIntent::AuthorizeScreenCapture,
                "SCREEN CAPTURE",
                ResultTarget::Capture,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_recheck(move || {
        if let Some(state) = weak.upgrade() {
            state.setup_dispatch(
                AccessIntent::RecheckMemoryAccess,
                view::RECHECK_MEMORY_ACCESS,
                ResultTarget::Recheck,
            );
        }
    });
}

fn wire_notifications(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_setup_whisper_notifications_changed(move |on| {
        if let Some(state) = weak.upgrade()
            && state.slices.borrow().setup.configured
        {
            state.setup_dispatch(
                AccessIntent::SetWhisperNotifications(on),
                "WHISPER ALERTS",
                ResultTarget::Whisper,
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_setup_trade_sale_prompts_changed(move |on| {
        if let Some(state) = weak.upgrade()
            && state.slices.borrow().setup.configured
        {
            state.setup_dispatch(
                AccessIntent::SetTradeSalePrompts(on),
                "TRADE SALE PROMPTS",
                ResultTarget::TradeSale,
            );
        }
    });
}
