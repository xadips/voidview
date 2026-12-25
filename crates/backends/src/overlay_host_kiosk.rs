//! Validation and presentation of the current Ducat kiosk read.

use super::*;

#[derive(Default)]
pub(super) struct KioskTracker {
    pub(super) last: KioskSlice,
    pub(super) valid: bool,
}

impl KioskTracker {
    pub(super) fn should_sync(&self, state: &State, new: &KioskSlice, refresh: bool) -> bool {
        !state.kiosk_superseded(new.session)
            && (*new != self.last || refresh || state.restore_kiosk)
    }

    pub(super) fn sync(
        &mut self,
        state: &mut State,
        tx: &overlay::OverlaySender,
        new: &KioskSlice,
        prices: Option<&PriceTable>,
        refresh: bool,
    ) {
        sync_kiosk(state, tx, &self.last, new, prices, &mut self.valid);
        refresh_kiosk_view(tx, new, prices, self.valid, refresh || state.restore_kiosk);
        state.restore_kiosk = false;
        self.last = new.clone();
    }

    pub(super) fn disabled(&mut self, state: &mut State, new: &KioskSlice) {
        withdraw_disabled_kiosk(state, &self.last, new, &mut self.valid);
        self.last = new.clone();
    }
}

pub(super) fn sync_kiosk(
    state: &mut State,
    tx: &overlay::OverlaySender,
    old: &KioskSlice,
    new: &KioskSlice,
    prices: Option<&PriceTable>,
    valid: &mut bool,
) {
    let read_changed = validate_kiosk_read(old, new, valid);
    if !*valid {
        state.invalidate_kiosk();
    }
    refresh_kiosk_view(tx, new, prices, *valid, read_changed);
}

fn validate_kiosk_read(old: &KioskSlice, new: &KioskSlice, valid: &mut bool) -> bool {
    if viewport_changed(old, new)
        || old.session != new.session
        || new.read_latency.is_none()
        || new.scroll_dy.is_none()
        || new.interface.as_deref() != Some("full")
    {
        *valid = false;
    }
    let read_changed = settled_read_changed(old, new);
    let settled = new.settled_look == Some(new.scroll.look)
        && new.session.is_some()
        && new.settled_session == new.session
        && new.geometry.is_some()
        && new.settled_geometry == new.geometry;
    if read_changed {
        *valid = settled && new.scroll_dy.is_some() && new.interface.as_deref() == Some("full");
    }
    if new.state != KioskState::Open || !settled || new.scroll.dy != Some(0) {
        *valid = false;
    }
    read_changed
}

pub(super) fn withdraw_disabled_kiosk(
    state: &mut State,
    old: &KioskSlice,
    new: &KioskSlice,
    valid: &mut bool,
) {
    validate_kiosk_read(old, new, valid);
    state.invalidate_kiosk();
}

pub(super) fn refresh_kiosk_view(
    tx: &overlay::OverlaySender,
    kiosk: &KioskSlice,
    prices: Option<&PriceTable>,
    valid: bool,
    changed: bool,
) {
    if changed
        && valid
        && kiosk.state == KioskState::Open
        && let Some(view) = kiosk_view(kiosk, prices)
    {
        let _ = tx.send(OverlayCommand::Show(OverlayContent::Kiosk(Arc::new(view))));
    }
}

// A changed geometry alone may be paired with an older read. A move preserving the
// viewport can reuse it, but a resize or interface change must await a new settled read.
pub(super) fn viewport_changed(old: &KioskSlice, new: &KioskSlice) -> bool {
    if old.interface != new.interface {
        return true;
    }
    match (&old.geometry, &new.geometry) {
        (Some(a), Some(b)) => {
            let a_rect = a.window_logical_rect();
            let b_rect = b.window_logical_rect();
            a.buffer_px() != b.buffer_px()
                || (a_rect.width, a_rect.height) != (b_rect.width, b_rect.height)
        }
        (None, None) => false,
        _ => true,
    }
}
pub(super) fn settled_read_changed(old: &KioskSlice, new: &KioskSlice) -> bool {
    new.geometry.is_some()
        && new.read_latency.is_some()
        && (new.read_latency != old.read_latency
            || new.settled_look != old.settled_look
            || new.settled_session != old.settled_session
            || new.settled_geometry != old.settled_geometry
            || new.grid != old.grid
            || new.session != old.session
            || new.cells != old.cells
            || new.basket != old.basket
            || new.scroll_dy != old.scroll_dy)
}
