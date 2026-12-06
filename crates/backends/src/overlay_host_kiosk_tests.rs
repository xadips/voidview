use super::kiosk::{refresh_kiosk_view, sync_kiosk, withdraw_disabled_kiosk};
use super::tests::{geometry, kiosk};
use super::*;

struct NoWake;
impl overlay::Wake for NoWake {
    fn wake(&self) {}
}
struct Harness {
    state: State,
    tx: overlay::OverlaySender,
    rx: overlay::OverlayReceiver,
    last: KioskSlice,
    valid: bool,
}

#[test]
fn matching_manual_scan_restores_a_previously_suppressed_kiosk_read() {
    let now = Instant::now();
    let (tx, rx) = overlay::channel(Arc::new(NoWake));
    let mut tracker = super::kiosk::KioskTracker::default();
    let mut state = State::default();
    let slice = kiosk();
    let slices = Slices {
        kiosk: Arc::new(slice.clone()),
        ..Default::default()
    };
    tracker.sync(&mut state, &tx, &slice, None, false);
    for command in rx.drain() {
        state.apply(command, now);
    }
    assert!(state.kiosk.is_some());
    let geometry = slice.geometry.as_ref().unwrap();
    let other = ManualView::Reward(
        manual_reward(vec![], None, None),
        recognize::Interface::Full,
    );
    state.supersede_automatic(&slices, &other, geometry);
    assert!(state.kiosk.is_none() && state.kiosk_superseded(slice.session));

    let matching = ManualView::Kiosk(kiosk_view(&slice, None).unwrap());
    state.supersede_automatic(&slices, &matching, geometry);
    assert!(tracker.should_sync(&state, &slice, false));
    tracker.sync(&mut state, &tx, &slice, None, false);
    for command in rx.drain() {
        state.apply(command, now);
    }
    assert_eq!(state.kiosk.as_ref().map(|view| view.session), slice.session);
    assert!(!state.restore_kiosk);
}
impl Harness {
    fn new() -> Self {
        let (tx, rx) = overlay::channel(Arc::new(NoWake));
        Self {
            state: State::default(),
            tx,
            rx,
            last: KioskSlice::default(),
            valid: false,
        }
    }
    fn update(&mut self, slice: KioskSlice, at: Instant) {
        sync_kiosk(
            &mut self.state,
            &self.tx,
            &self.last,
            &slice,
            None,
            &mut self.valid,
        );
        for command in self.rx.drain() {
            self.state.apply(command, at);
        }
        self.last = slice;
        self.state.step(at);
    }
    fn scroll(&mut self, dy: Option<i32>, at: Instant) {
        let mut slice = self.last.clone();
        slice.scroll.look += 1;
        slice.scroll.dy = dy;
        self.update(slice, at);
    }
    fn disabled(&mut self, slice: KioskSlice) {
        withdraw_disabled_kiosk(&mut self.state, &self.last, &slice, &mut self.valid);
        self.last = slice;
    }
    fn reenable(&mut self, at: Instant) {
        let slice = self.last.clone();
        self.reenable_slice(slice, at);
    }
    fn reenable_slice(&mut self, slice: KioskSlice, at: Instant) {
        sync_kiosk(
            &mut self.state,
            &self.tx,
            &self.last,
            &slice,
            None,
            &mut self.valid,
        );
        refresh_kiosk_view(&self.tx, &slice, None, self.valid, true);
        for command in self.rx.drain() {
            self.state.apply(command, at);
        }
        self.last = slice;
        self.state.step(at);
    }
}
#[test]
fn hidden_kiosk_reuses_only_a_safe_unchanged_read() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    h.disabled(h.last.clone());
    assert!(h.valid && h.state.kiosk.is_none());
    h.reenable(now + Duration::from_secs(1));
    assert!(h.state.kiosk.is_some());

    h.disabled(h.last.clone());
    let mut resized = h.last.clone();
    resized.geometry = Some(geometry(100, 1200));
    h.disabled(resized);
    assert!(!h.valid);
    h.reenable(now + Duration::from_secs(2));
    assert!(h.state.kiosk.is_none(), "stale geometry cannot return");
    let mut fresh = h.last.clone();
    fresh.read_latency = Some(Duration::from_millis(43));
    fresh.settled_look = Some(fresh.scroll.look);
    fresh.settled_geometry = fresh.geometry.clone();
    h.update(fresh, now + Duration::from_secs(3));
    assert!(h.valid && h.state.kiosk.is_some());
}

#[test]
fn hidden_kiosk_movement_unreadability_and_new_session_invalidate_read() {
    for change in 0..4 {
        let now = Instant::now();
        let mut h = Harness::new();
        h.update(kiosk(), now);
        h.disabled(h.last.clone());
        let mut next = h.last.clone();
        match change {
            0 => {
                next.scroll.look += 1;
                next.scroll.dy = Some(10);
            }
            1 => {
                next.scroll.look += 1;
                next.scroll.dy = None;
            }
            2 => {
                next.session = Some(99);
            }
            _ => {
                // A coalesced look may end at rest after an unseen scroll.
                next.scroll.look += 2;
                next.scroll.dy = Some(0);
            }
        }
        h.disabled(next);
        h.reenable(now + Duration::from_secs(1));
        assert!(!h.valid && h.state.kiosk.is_none());
    }
}
#[test]
fn disabling_after_scroll_requires_a_fresh_settled_read() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    h.scroll(Some(35), now + Duration::from_millis(200));
    h.disabled(h.last.clone());
    h.reenable(now + Duration::from_secs(1));
    assert!(!h.valid && h.state.kiosk.is_none());
}
#[test]
fn hidden_motion_then_same_hash_confirmation_restores_read() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    h.disabled(h.last.clone());
    let mut moved = h.last.clone();
    moved.scroll.look += 1;
    moved.scroll.dy = Some(20);
    h.disabled(moved);
    assert!(!h.valid);

    // The backend confirmed the original pixels at rest without repeating OCR.
    let mut confirmed = h.last.clone();
    confirmed.scroll.look += 2;
    confirmed.scroll.dy = Some(0);
    confirmed.settled_look = Some(confirmed.scroll.look);
    h.disabled(confirmed);
    assert!(h.valid && h.state.kiosk.is_none());
    h.reenable(now + Duration::from_secs(1));
    assert!(h.valid && h.state.kiosk.is_some());
}
#[test]
fn hidden_geometry_change_requires_confirmation_of_the_new_frame() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    h.disabled(h.last.clone());
    let mut resized = h.last.clone();
    resized.geometry = Some(geometry(100, 1200));
    h.disabled(resized);
    assert!(!h.valid);

    // A reusable settled frame confirms the new geometry at the same scroll ordinal.
    let mut confirmed = h.last.clone();
    confirmed.settled_geometry = confirmed.geometry.clone();
    h.disabled(confirmed);
    assert!(h.valid && h.state.kiosk.is_none());
    h.reenable(now + Duration::from_secs(1));
    assert!(h.state.kiosk.is_some());
}
#[test]
fn coalesced_motion_or_blind_look_on_enable_cannot_reshow_old_read() {
    for delta in [Some(20), None] {
        let now = Instant::now();
        let mut h = Harness::new();
        h.update(kiosk(), now);
        h.disabled(h.last.clone());
        let mut coalesced = h.last.clone();
        // Even an intervening new read cannot cover the later motion.
        coalesced.settled_look = Some(coalesced.scroll.look + 1);
        coalesced.read_latency = Some(Duration::from_millis(43));
        coalesced.scroll.look += 2;
        coalesced.scroll.dy = delta;
        h.reenable_slice(coalesced, now + Duration::from_secs(1));
        assert!(!h.valid && h.state.kiosk.is_none());
    }
}
#[test]
fn motion_withdraws_prices_until_the_frame_is_confirmed_at_rest() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    assert!(h.valid && h.state.kiosk.is_some());

    h.scroll(Some(35), now + Duration::from_millis(100));
    assert!(!h.valid && h.state.kiosk.is_none());
    h.scroll(Some(0), now + Duration::from_millis(160));
    assert!(!h.valid && h.state.kiosk.is_none());

    let mut settled = h.last.clone();
    settled.settled_look = Some(settled.scroll.look);
    settled.scroll_dy = Some(35);
    settled.read_latency = Some(Duration::from_millis(43));
    h.update(settled, now + Duration::from_millis(220));
    assert!(h.valid && h.state.kiosk.is_some());
    assert_eq!(h.state.kiosk.as_ref().unwrap().scroll_dy, 35.0);
}

#[test]
fn coalesced_motion_and_blind_looks_cannot_reshow_old_prices() {
    for delta in [Some(0), Some(20), None] {
        let now = Instant::now();
        let mut h = Harness::new();
        h.update(kiosk(), now);
        let mut next = h.last.clone();
        next.scroll.look += 2;
        next.scroll.dy = delta;
        h.update(next, now + Duration::from_millis(100));
        assert!(!h.valid && h.state.kiosk.is_none());
    }
}

#[test]
fn closing_immediately_withdraws_the_kiosk_and_requires_fresh_evidence() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    let mut closing = h.last.clone();
    closing.state = KioskState::Closing;
    h.update(closing, now + Duration::from_millis(100));
    assert!(!h.valid && h.state.kiosk.is_none());
    assert!(!h.state.kiosk_motion.is_visible());

    let mut reopened = h.last.clone();
    reopened.state = KioskState::Open;
    h.update(reopened, now + Duration::from_millis(200));
    assert!(!h.valid && h.state.kiosk.is_none());
    let mut fresh = h.last.clone();
    fresh.scroll.look += 1;
    fresh.settled_look = Some(fresh.scroll.look);
    h.update(fresh, now + Duration::from_millis(300));
    assert!(h.valid && h.state.kiosk.is_some());
}

#[test]
fn rebuild_invalidates_and_readable_looks_cannot_revive_stale_view() {
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    assert!(h.valid && h.state.kiosk.is_some());
    let mut reset = h.last.clone();
    reset.read_latency = None;
    reset.scroll_dy = None;
    reset.cells.clear();
    reset.basket.clear();
    h.update(reset, now + Duration::from_secs(1));
    assert!(!h.valid && h.state.kiosk.is_none() && !h.state.kiosk_motion.is_visible());
    h.scroll(Some(0), now + Duration::from_secs(2));
    assert!(!h.valid && h.state.kiosk.is_none());
    let mut closing = h.last.clone();
    closing.state = KioskState::Closing;
    h.update(closing, now + Duration::from_secs(3));
    assert!(!h.valid && h.state.kiosk.is_none());
    let mut fresh = h.last.clone();
    fresh.state = KioskState::Open;
    fresh.read_latency = Some(Duration::from_millis(42));
    fresh.scroll_dy = Some(0);
    fresh.settled_look = Some(fresh.scroll.look);
    h.update(fresh, now + Duration::from_secs(4));
    assert!(h.valid && h.state.kiosk.is_some());
}
#[test]
fn unsupported_layouts_are_suppressed() {
    assert_eq!(reward_layout(Some("full")), Some(corpus::Interface::Full));
    assert_eq!(
        reward_layout(Some("legacy")),
        Some(corpus::Interface::Legacy)
    );
    assert_eq!(reward_layout(Some("custom")), None);
    assert_eq!(reward_layout(None), None);
    let now = Instant::now();
    let mut h = Harness::new();
    h.update(kiosk(), now);
    for interface in ["legacy", "custom"] {
        let mut unsupported = kiosk();
        unsupported.interface = Some(interface.into());
        h.update(unsupported, now + Duration::from_secs(1));
        assert!(!h.valid && h.state.kiosk.is_none());
    }
}
