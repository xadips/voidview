use super::manual::manual_view;
#[cfg(test)]
pub(super) use super::manual::manual_view_for_slices;
use super::*;
use runtime::overlay::OverlayScanStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisitKind {
    Cycle,
    Manual,
    Chat(u64),
}

#[derive(Clone, Copy)]
struct Visit {
    expires: Instant,
    kind: VisitKind,
}

pub(super) struct RivenHost {
    config: Option<Arc<crate::riven_overlay::Config>>,
    last_cycle: u64,
    last_chat: u64,
    last_scan: u64,
    last_mode: runtime::access::AccessMode,
    last_window: Option<placement::TrackedWindow>,
    last_reward: (Option<u64>, RewardPhase),
    last_kiosk: (Option<u64>, KioskState),
    last_status: Option<(u64, OverlayScanStatus)>,
    gate: Arc<AtomicBool>,
    worker: Option<crate::riven_overlay::Worker>,
    worker_chat: bool,
    pending: Option<Visit>,
    active: Option<Visit>,
    #[cfg(target_os = "linux")]
    portal: Option<Arc<crate::portal::DesktopPortal>>,
    snapshot: Option<crate::riven_overlay::manual_overlay::RivenSnapshot>,
}
pub(super) struct RivenFrame<'a> {
    pub(super) slices: &'a Slices,
    pub(super) state: &'a mut State,
    pub(super) tracked: Option<placement::TrackedWindow>,
    pub(super) coordinator: &'a mut OverlayCoordinator,
    pub(super) feed: &'a OverlayFeed,
    pub(super) cancel: &'a CancelToken,
    pub(super) now: Instant,
}
impl RivenHost {
    pub(super) fn new(
        config: Option<Arc<crate::riven_overlay::Config>>,
        slices: &Slices,
        tracked: Option<placement::TrackedWindow>,
    ) -> Self {
        Self {
            config,
            // Cues and requests may arrive while the host starts. Their expiry and the request's
            // host generation are checked in step before a visit can begin.
            last_cycle: 0,
            last_chat: 0,
            last_scan: if slices.overlay_scan.requested_at.is_some() {
                0
            } else {
                slices.overlay_scan.sequence
            },
            last_mode: slices.setup.mode,
            last_window: tracked,
            last_reward: (slices.reward.session, slices.reward.phase),
            last_kiosk: (slices.kiosk.session, slices.kiosk.state),
            last_status: None,
            gate: Arc::new(AtomicBool::new(false)),
            worker: None,
            worker_chat: false,
            pending: None,
            active: None,
            #[cfg(target_os = "linux")]
            portal: None,
            snapshot: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn set_portal(&mut self, portal: Option<Arc<crate::portal::DesktopPortal>>) {
        self.portal = portal;
    }

    fn automatic_capture_allowed(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.portal {
            return !portal.manual_only();
        }
        true
    }

    fn portal_stream(&self) -> Option<Option<u64>> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.portal {
            return Some(portal.generation());
        }
        None
    }

    fn status(&mut self, feed: &OverlayFeed, status: OverlayScanStatus) {
        if self
            .active
            .is_some_and(|visit| matches!(visit.kind, VisitKind::Chat(_)))
            || self
                .pending
                .is_some_and(|visit| matches!(visit.kind, VisitKind::Chat(_)))
        {
            return;
        }
        if self.last_status != Some((self.last_scan, status)) {
            self.last_status = Some((self.last_scan, status));
            feed.overlay_scan_status(self.last_scan, status);
        }
    }

    fn retire(&mut self, state: &mut State) {
        self.snapshot = None;
        if let Some(worker) = &mut self.worker {
            worker.retire();
        }
        state.riven = None;
        state.manual = None;
    }

    fn retire_for_cycle_handoff(&mut self, state: &mut State) {
        let snapshot = self
            .active
            .filter(|visit| matches!(visit.kind, VisitKind::Cycle | VisitKind::Manual))
            .and(self.snapshot.clone());
        self.retire(state);
        self.snapshot = snapshot;
    }

    pub(super) fn window_replaced(
        &mut self,
        state: &mut State,
        slices: &Slices,
        feed: &OverlayFeed,
    ) {
        self.gate.store(false, Ordering::Release);
        self.retire(state);
        self.pending = None;
        self.active = None;
        self.last_cycle = slices.riven_cycle.sequence;
        self.last_chat = slices.riven_chat.sequence;
        self.last_scan = slices.overlay_scan.sequence;
        if slices.overlay_scan.requested_at.is_some() {
            self.status(feed, OverlayScanStatus::WindowUnavailable);
        }
    }

    pub(super) fn step(&mut self, frame: RivenFrame<'_>) {
        let RivenFrame {
            slices,
            state,
            tracked,
            coordinator,
            feed,
            cancel,
            now,
        } = frame;
        let automatic = self.automatic_capture_allowed();
        let busy = self.update_automatic_sessions(slices, state, feed, automatic);
        self.clear_disabled_snapshot(slices);
        if matches!(state.manual, Some(ManualView::Picker(_)))
            && (!slices.setup.preferences.relic_overlay
                || !slices.setup.mode.policy().acquire_inventory)
        {
            self.retire(state);
            self.active = None;
            self.pending = None;
            self.status(feed, OverlayScanStatus::Idle);
        }
        let enabled = (slices.setup.preferences.riven_overlay
            || slices.setup.preferences.relic_overlay
            || slices.setup.preferences.kiosk_overlay)
            && slices.setup.mode.policy().capture_screen
            && slices.health.game_running;
        if !slices.setup.preferences.riven_overlay
            && matches!(state.manual, Some(ManualView::Preview(_)))
        {
            state.manual = None;
            self.status(
                feed,
                if enabled {
                    OverlayScanStatus::Scanning
                } else {
                    OverlayScanStatus::Idle
                },
            );
        }
        let manual = self.manual_visit(slices);
        let portal_stream = self.portal_stream();
        let manual_portal = manual && portal_stream.is_some();
        let window_available = if manual_portal {
            portal_stream.flatten().is_some()
        } else {
            tracked.is_some()
        };
        let allowed = enabled && window_available && (!busy || manual);
        self.gate.store(allowed, Ordering::Release);

        let chat_disabled = !slices.setup.preferences.riven_overlay
            && (self
                .active
                .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)))
                || self
                    .pending
                    .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_))));
        if !enabled || chat_disabled || (busy && !manual) || slices.setup.mode != self.last_mode {
            let chat = self
                .active
                .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)))
                || self
                    .pending
                    .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)));
            self.retire(state);
            self.pending = None;
            self.active = None;
            if chat {
                // Automatic preview has no public scan outcome.
            } else if busy {
                self.status(feed, OverlayScanStatus::Busy);
            } else if !slices.health.game_running {
                self.status(feed, OverlayScanStatus::NoGame);
            } else {
                self.status(feed, OverlayScanStatus::Idle);
            }
        } else if !manual_portal && tracked != self.last_window && self.last_window.is_some() {
            self.retire(state);
            let previous = self.active.take().filter(|visit| now <= visit.expires);
            if self.pending.is_none() {
                self.pending = previous;
            }
            self.status(
                feed,
                if self.pending.is_some() {
                    OverlayScanStatus::WaitingForWindow
                } else {
                    OverlayScanStatus::WindowUnavailable
                },
            );
        }
        self.last_mode = slices.setup.mode;
        self.last_window = tracked.clone();

        // Drain validated withdrawal before transferring evidence to a new worker.
        self.update_worker(state, slices, tracked.as_ref(), coordinator, feed, allowed);
        self.handle_cues(slices, state, feed, enabled, busy);
        self.update_worker(state, slices, tracked.as_ref(), coordinator, feed, allowed);
        let can_start = self.pending.is_some_and(|visit| {
            if visit.kind == VisitKind::Manual {
                portal_stream.map_or(tracked.is_some(), |stream| stream.is_some())
            } else {
                automatic && tracked.is_some() && !busy
            }
        });
        self.gate
            .store(enabled && (allowed || can_start), Ordering::Release);
        self.start_pending(feed, cancel, now, enabled && can_start);
    }

    fn update_automatic_sessions(
        &mut self,
        slices: &Slices,
        state: &mut State,
        feed: &OverlayFeed,
        automatic: bool,
    ) -> bool {
        let busy = automatic
            && ((slices.setup.preferences.relic_overlay
                && !state.reward_superseded(slices.reward.session)
                && !matches!(slices.reward.phase, RewardPhase::Idle | RewardPhase::Armed))
                || (slices.setup.preferences.kiosk_overlay
                    && !state.kiosk_superseded(slices.kiosk.session)
                    && slices.kiosk.state != KioskState::Closed)
                || state.reward_presence.is_visible()
                || state.kiosk_motion.is_visible());
        let reward_now = (slices.reward.session, slices.reward.phase);
        let kiosk_now = (slices.kiosk.session, slices.kiosk.state);
        let new_reward = automatic
            && slices.setup.preferences.relic_overlay
            && !state.reward_superseded(reward_now.0)
            && reward_now.0.is_some()
            && !matches!(reward_now.1, RewardPhase::Idle | RewardPhase::Armed)
            && (reward_now.0 != self.last_reward.0
                || matches!(self.last_reward.1, RewardPhase::Idle | RewardPhase::Armed));
        let new_kiosk = automatic
            && slices.setup.preferences.kiosk_overlay
            && !state.kiosk_superseded(kiosk_now.0)
            && kiosk_now.0.is_some()
            && kiosk_now.1 == KioskState::Open
            && (kiosk_now.0 != self.last_kiosk.0 || self.last_kiosk.1 == KioskState::Closed);
        self.last_reward = reward_now;
        self.last_kiosk = kiosk_now;
        let protect_manual_reward = self.manual_visit(slices)
            && (state.manual.is_none() || matches!(state.manual, Some(ManualView::Reward(..))));
        if (new_kiosk || (new_reward && !protect_manual_reward))
            && (self
                .active
                .is_some_and(|visit| visit.kind == VisitKind::Manual)
                || self
                    .pending
                    .is_some_and(|visit| visit.kind == VisitKind::Manual))
        {
            self.retire(state);
            self.active = None;
            self.pending = None;
            self.status(feed, OverlayScanStatus::Busy);
        }
        busy
    }

    fn manual_visit(&self, slices: &Slices) -> bool {
        self.active
            .is_some_and(|visit| visit.kind == VisitKind::Manual)
            || self
                .pending
                .is_some_and(|visit| visit.kind == VisitKind::Manual)
            || (slices.overlay_scan.sequence != self.last_scan
                && slices.overlay_scan.requested_at.is_some())
    }

    fn clear_disabled_snapshot(&mut self, slices: &Slices) {
        if !slices.setup.preferences.riven_overlay {
            self.snapshot = None;
        }
    }

    fn handle_cues(
        &mut self,
        slices: &Slices,
        state: &mut State,
        feed: &OverlayFeed,
        enabled: bool,
        busy: bool,
    ) {
        let automatic = self.automatic_capture_allowed();
        if automatic && slices.riven_cycle.sequence != self.last_cycle {
            self.last_cycle = slices.riven_cycle.sequence;
            if let Some(at) = slices
                .riven_cycle
                .observed_at
                .filter(|_| enabled && !busy && slices.setup.preferences.riven_overlay)
            {
                self.retire_for_cycle_handoff(state);
                self.active = None;
                self.pending = at.checked_add(Duration::from_secs(5)).map(|expires| Visit {
                    expires,
                    kind: VisitKind::Cycle,
                });
            } else if slices.riven_cycle.observed_at.is_none() {
                self.retire(state);
                self.pending = None;
                self.active = None;
            }
        }
        if automatic && slices.riven_chat.sequence != self.last_chat {
            self.last_chat = slices.riven_chat.sequence;
            let chat_active = self
                .active
                .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)))
                || self
                    .pending
                    .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)));
            let occupied = self
                .active
                .is_some_and(|v| !matches!(v.kind, VisitKind::Chat(_)))
                || self
                    .pending
                    .is_some_and(|v| !matches!(v.kind, VisitKind::Chat(_)))
                || (slices.overlay_scan.sequence != self.last_scan
                    && slices.overlay_scan.requested_at.is_some());
            if chat_active {
                self.retire(state);
                self.active = None;
                self.pending = None;
            }
            if !occupied && enabled && !busy && slices.setup.preferences.riven_overlay {
                self.pending = slices
                    .riven_chat
                    .observed_at
                    .and_then(|at| at.checked_add(Duration::from_secs(5)))
                    .map(|expires| Visit {
                        expires,
                        kind: VisitKind::Chat(slices.riven_chat.sequence),
                    });
            }
        }
        if slices.overlay_scan.sequence != self.last_scan {
            self.last_scan = slices.overlay_scan.sequence;
            self.last_status = None;
            if slices.overlay_scan.generation == feed.generation()
                && let Some(at) = slices.overlay_scan.requested_at
            {
                self.retire_for_cycle_handoff(state);
                self.active = None;
                if enabled && self.portal_stream() == Some(None) {
                    self.snapshot = None;
                    self.pending = None;
                    self.status(feed, OverlayScanStatus::CaptureUnavailable);
                } else if enabled {
                    self.pending = at
                        .checked_add(Duration::from_secs(20))
                        .map(|expires| Visit {
                            expires,
                            kind: VisitKind::Manual,
                        });
                    self.status(feed, OverlayScanStatus::WaitingForWindow);
                } else {
                    self.pending = None;
                    self.status(
                        feed,
                        if busy {
                            OverlayScanStatus::Busy
                        } else {
                            OverlayScanStatus::NoGame
                        },
                    );
                }
            } else if slices.overlay_scan.requested_at.is_none() {
                if self
                    .active
                    .is_some_and(|visit| visit.kind == VisitKind::Manual)
                    || self
                        .pending
                        .is_some_and(|visit| visit.kind == VisitKind::Manual)
                {
                    self.retire(state);
                    self.pending = None;
                    self.active = None;
                }
                self.status(feed, OverlayScanStatus::Idle);
            }
        }
    }

    fn update_worker(
        &mut self,
        state: &mut State,
        slices: &Slices,
        tracked: Option<&placement::TrackedWindow>,
        coordinator: &mut OverlayCoordinator,
        feed: &OverlayFeed,
        allowed: bool,
    ) {
        loop {
            let (message, finished) = self.next_worker_message();
            let Some(message) = message else {
                if finished {
                    self.finish_worker(state, feed, allowed);
                }
                break;
            };
            match message {
                crate::riven_overlay::Message::Snapshot(snapshot, geometry)
                    if allowed
                        && slices.setup.preferences.riven_overlay
                        && self.can_place(
                            &geometry,
                            tracked,
                            self.manual_portal_frame(&geometry),
                        ) =>
                {
                    self.snapshot = snapshot;
                }
                crate::riven_overlay::Message::Shown(view, geometry)
                    if allowed && self.can_place(&geometry, tracked, false) =>
                {
                    let status = if view.single {
                        OverlayScanStatus::Current
                    } else {
                        OverlayScanStatus::Comparison
                    };
                    coordinator.set_frame_geometry(geometry);
                    state.riven = Some(view);
                    state.manual = None;
                    self.set_riven_placed(true);
                    self.status(feed, status);
                }
                crate::riven_overlay::Message::Manual(read, geometry)
                    if allowed
                        && (self.can_place(&geometry, tracked, false)
                            || self.manual_portal_frame(&geometry)
                            || self.manual_sway_frame(&geometry, tracked)) =>
                {
                    let picker_read = matches!(&read, crate::riven_overlay::ManualRead::Picker(_));
                    let preview_read =
                        matches!(&read, crate::riven_overlay::ManualRead::Preview(_));
                    if !matches!(&read, crate::riven_overlay::ManualRead::Riven(_)) {
                        self.snapshot = None;
                    }
                    let Some((status, manual)) = manual_view(read, feed) else {
                        if preview_read {
                            continue;
                        }
                        self.retire(state);
                        if picker_read {
                            let latest = feed.snapshot().slices;
                            if latest.setup.preferences.relic_overlay
                                && latest.setup.mode.policy().acquire_inventory
                            {
                                self.status(feed, OverlayScanStatus::RelicPickerNeedsData);
                            }
                        }
                        return;
                    };
                    if !self.can_place(&geometry, tracked, self.manual_portal_frame(&geometry)) {
                        self.manual_placement_unavailable(state, coordinator, feed, &manual);
                        continue;
                    }
                    if self
                        .active
                        .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)))
                    {
                        if !matches!(manual, ManualView::Preview(_)) {
                            continue;
                        }
                    } else {
                        state.supersede_automatic(slices, &manual, &geometry);
                    }
                    coordinator.set_frame_geometry(geometry);
                    if matches!(manual, ManualView::Riven(_)) {
                        self.set_riven_placed(true);
                    }
                    state.manual = Some(manual);
                    state.riven = None;
                    self.status(feed, status);
                }
                crate::riven_overlay::Message::Manual(_, _)
                | crate::riven_overlay::Message::Shown(_, _)
                    if allowed =>
                {
                    self.retire(state);
                    self.active = None;
                    self.pending = None;
                    self.status(feed, OverlayScanStatus::WindowUnavailable);
                }
                crate::riven_overlay::Message::Status(status) if allowed => {
                    state.riven = None;
                    state.manual = None;
                    self.status(feed, status);
                }
                crate::riven_overlay::Message::ManualStatus(status, evidence) if allowed => {
                    self.apply_manual_status(state, slices, feed, status, evidence);
                }
                crate::riven_overlay::Message::Expired if allowed => {
                    self.expire_visit(state, feed);
                }
                crate::riven_overlay::Message::Hidden if allowed => {
                    state.riven = None;
                    state.manual = None;
                    self.status(feed, OverlayScanStatus::Idle);
                }
                _ => {
                    state.riven = None;
                    state.manual = None;
                }
            }
        }
    }

    fn apply_manual_status(
        &mut self,
        state: &mut State,
        slices: &Slices,
        feed: &OverlayFeed,
        status: OverlayScanStatus,
        evidence: crate::riven_overlay::ManualEvidence,
    ) {
        use crate::riven_overlay::ManualEvidence;
        self.invalidate_for_manual_evidence(evidence);
        if evidence == ManualEvidence::PreviewChanged
            && !matches!(state.manual, Some(ManualView::Preview(_)))
        {
            return;
        }
        if self
            .active
            .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)))
        {
            if matches!(
                evidence,
                ManualEvidence::PreviewChanged | ManualEvidence::ValidatedLoss
            ) {
                state.manual = None;
            }
        } else {
            update_manual_status(state, slices, status, evidence);
        }
        self.status(feed, status);
    }

    fn set_riven_placed(&self, placed: bool) {
        if let Some(worker) = &self.worker {
            worker.set_riven_placed(placed);
        }
    }

    fn manual_placement_unavailable(
        &mut self,
        state: &mut State,
        coordinator: &mut OverlayCoordinator,
        feed: &OverlayFeed,
        manual: &ManualView,
    ) {
        coordinator.clear_frame_geometry();
        state.manual = None;
        state.riven = None;
        self.set_riven_placed(false);
        let status = match manual {
            ManualView::Reward(..) | ManualView::Picker(..) => {
                OverlayScanStatus::RewardPlacementUnavailable
            }
            ManualView::Kiosk(..) => OverlayScanStatus::KioskPlacementUnavailable,
            ManualView::Riven(..) | ManualView::Preview(..) => {
                OverlayScanStatus::RivenPlacementUnavailable
            }
        };
        self.status(feed, status);
    }

    fn manual_portal_frame(&self, geometry: &capture::FrameGeometry) -> bool {
        self.active
            .is_some_and(|visit| visit.kind == VisitKind::Manual)
            && geometry
                .portal_generation()
                .is_some_and(|generation| self.portal_stream() == Some(Some(generation)))
    }

    fn manual_sway_frame(
        &self,
        geometry: &capture::FrameGeometry,
        tracked: Option<&placement::TrackedWindow>,
    ) -> bool {
        #[cfg(target_os = "linux")]
        if self
            .active
            .is_some_and(|visit| visit.kind == VisitKind::Manual)
        {
            return tracked.is_some_and(|window| {
                geometry.foreign_toplevel().is_some()
                    && geometry.foreign_toplevel() == window.foreign_toplevel.as_deref()
            });
        }
        let _ = (geometry, tracked);
        false
    }

    fn can_place(
        &self,
        geometry: &capture::FrameGeometry,
        tracked: Option<&placement::TrackedWindow>,
        permit_unfocused: bool,
    ) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(portal) = &self.portal {
            return (permit_unfocused || tracked.is_some()) && portal.matches(geometry);
        }
        let _ = permit_unfocused;
        tracked.is_some_and(|window| frame_matches_window(geometry, window))
    }

    fn invalidate_for_manual_evidence(&mut self, evidence: crate::riven_overlay::ManualEvidence) {
        if matches!(
            evidence,
            crate::riven_overlay::ManualEvidence::ValidatedLoss
                | crate::riven_overlay::ManualEvidence::PreviewChanged
        ) {
            self.snapshot = None;
        }
    }

    fn expire_visit(&mut self, state: &mut State, feed: &OverlayFeed) {
        self.snapshot = None;
        let status = if matches!(
            state.manual,
            Some(ManualView::Riven(_) | ManualView::Preview(_))
        ) {
            match self.last_status.map(|(_, status)| status) {
                Some(OverlayScanStatus::RivenIncomplete) => OverlayScanStatus::RivenIncomplete,
                Some(OverlayScanStatus::RivenUngraded) => OverlayScanStatus::RivenUngraded,
                Some(OverlayScanStatus::RivenPreviewUngraded) => {
                    OverlayScanStatus::RivenPreviewUngraded
                }
                _ => OverlayScanStatus::RivenExpired,
            }
        } else {
            OverlayScanStatus::Idle
        };
        state.riven = None;
        state.manual = None;
        self.status(feed, status);
    }

    fn start_pending(
        &mut self,
        feed: &OverlayFeed,
        cancel: &CancelToken,
        now: Instant,
        allowed: bool,
    ) {
        if self.pending.is_some_and(|visit| now > visit.expires) {
            let chat = self
                .pending
                .is_some_and(|v| matches!(v.kind, VisitKind::Chat(_)));
            self.pending = None;
            if !chat {
                self.status(feed, OverlayScanStatus::WindowUnavailable);
            }
        }
        if self.worker.is_none()
            && allowed
            && let Some(visit) = self.pending.take()
        {
            if let Some(config) = &self.config {
                self.worker = crate::riven_overlay::Worker::start(
                    Arc::clone(config),
                    feed.clone(),
                    cancel.clone(),
                    Arc::clone(&self.gate),
                    match visit.kind {
                        VisitKind::Manual => {
                            crate::riven_overlay::WorkerMode::Manual(self.last_scan)
                        }
                        VisitKind::Cycle => crate::riven_overlay::WorkerMode::Cycle,
                        VisitKind::Chat(sequence) => {
                            crate::riven_overlay::WorkerMode::Chat(sequence)
                        }
                    },
                    self.snapshot.clone(),
                );
                if self.worker.is_some() {
                    self.worker_chat = matches!(visit.kind, VisitKind::Chat(_));
                    self.active = Some(visit);
                    self.status(feed, OverlayScanStatus::Scanning);
                } else if !matches!(visit.kind, VisitKind::Chat(_)) {
                    self.status(feed, OverlayScanStatus::StartUnavailable);
                }
            } else if !matches!(visit.kind, VisitKind::Chat(_)) {
                self.status(feed, OverlayScanStatus::StartUnavailable);
            }
        }
    }

    fn next_worker_message(&mut self) -> (Option<crate::riven_overlay::Message>, bool) {
        let Some(worker) = &mut self.worker else {
            return (None, false);
        };
        let message = worker.poll();
        if message.is_none() && worker.finished() {
            // Recheck after joining the producer's completion: it can send after the first poll.
            (worker.poll(), true)
        } else {
            (message, false)
        }
    }

    fn reap_finished(&mut self, state: &mut State) {
        if self.pending.is_none() {
            self.snapshot = None;
        }
        state.riven = None;
        state.manual = None;
        self.worker = None;
        self.worker_chat = false;
        self.active = None;
    }

    fn finish_worker(&mut self, state: &mut State, feed: &OverlayFeed, allowed: bool) {
        let chat = self.worker_chat;
        self.reap_finished(state);
        if !chat
            && allowed
            && self.last_status.is_some_and(|(_, status)| {
                matches!(
                    status,
                    OverlayScanStatus::Current
                        | OverlayScanStatus::Comparison
                        | OverlayScanStatus::Reward
                        | OverlayScanStatus::RelicPicker
                        | OverlayScanStatus::Kiosk
                        | OverlayScanStatus::Scanning
                )
            })
        {
            self.status(feed, OverlayScanStatus::Idle);
        }
    }
}

fn update_manual_status(
    state: &mut State,
    slices: &Slices,
    status: OverlayScanStatus,
    evidence: crate::riven_overlay::ManualEvidence,
) {
    use crate::riven_overlay::ManualEvidence;
    if evidence == ManualEvidence::PreviewPending {
        state.riven = None;
        if matches!(
            state.manual,
            Some(ManualView::Riven(_) | ManualView::Picker(_))
        ) {
            state.manual = None;
        }
        return;
    }
    if evidence == ManualEvidence::PreviewChanged {
        if matches!(state.manual, Some(ManualView::Preview(_))) {
            state.manual = None;
        }
        return;
    }
    if evidence == ManualEvidence::ValidatedLoss {
        state.withdraw_automatic(slices);
    }
    // A changed frame is still being read. Keep its last Riven until the reader confirms a
    // departure, identifies a new card, or reports an error.
    if status == OverlayScanStatus::Scanning
        && evidence == ManualEvidence::NoValidatedLoss
        && matches!(
            state.manual,
            Some(ManualView::Riven(_) | ManualView::Preview(_))
        )
    {
        return;
    }
    state.riven = None;
    state.manual = None;
}

impl Drop for RivenHost {
    fn drop(&mut self) {
        self.gate.store(false, Ordering::Release);
        self.worker.take();
    }
}

pub(super) fn frame_matches_window(
    geometry: &capture::FrameGeometry,
    window: &placement::TrackedWindow,
) -> bool {
    #[cfg(windows)]
    {
        let tracked_identity = platform_host::window_identity(Some(window));
        if tracked_identity.is_none() || geometry.win32_window() != tracked_identity {
            return false;
        }
    }
    #[cfg(target_os = "linux")]
    if window.x11_identity.is_some() || geometry.x11_window().is_some() {
        return window.matches_x11(geometry);
    }
    #[cfg(target_os = "linux")]
    if window.foreign_toplevel.is_some() {
        return crate::overlay_host_sway::matches(geometry, window);
    }
    window.logical_rect == geometry.window_logical_rect()
        && window.output.name == geometry.output().name
        && window.output.scale == geometry.output().scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_picker_requires_full_access_and_held_data() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).preferences.relic_overlay = true;
        let read =
            || crate::riven_overlay::ManualRead::Picker(super::super::relic_picker_ocr::Era::Omnia);
        assert!(manual_view_for_slices(read(), &slices).is_none());
        Arc::make_mut(&mut slices.setup).mode = runtime::access::AccessMode::Full;
        assert!(manual_view_for_slices(read(), &slices).is_none());
    }

    #[test]
    fn manual_omnia_picker_ranks_held_standard_relics_only() {
        use runtime::collection::{CollectionRow, RelicCatalogRead, RelicHoldings};
        use warframe_acquisition::{CatalogLoadSource, PriceTable, RelicRewardIndex};

        let mut slices = Slices::default();
        let setup = Arc::make_mut(&mut slices.setup);
        setup.preferences.relic_overlay = true;
        setup.mode = runtime::access::AccessMode::Full;
        let collection = Arc::make_mut(&mut slices.collection);
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"Lith A1 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"Axi B1 Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/C","name":"Requiem I Intact","rewards":[{"chance":100,"item":{"name":"Cheap Prime Part"}}]}
        ]"#).unwrap();
        collection.relic_catalog = Some(RelicCatalogRead {
            index: Arc::new(index),
            source: CatalogLoadSource::StaleCache,
            fetched_unix: 0,
            snapshot_date: None,
            requires_refresh: false,
        });
        collection.overlay_data.prices = Some(Arc::new(
            PriceTable::from_dump_json(
                br#"{"Cheap Prime Part":[{"order_type":"sell","median":5,"volume":4}]}"#,
                "2026-07-27",
            )
            .unwrap(),
        ));
        collection.relic_holdings = Some(RelicHoldings {
            absence_known: true,
            rows: ["A", "B", "C"]
                .into_iter()
                .map(|suffix| CollectionRow {
                    id: format!("/Lotus/Types/Game/Projections/{suffix}"),
                    quantity: 2,
                    ..Default::default()
                })
                .collect(),
        });
        let read =
            crate::riven_overlay::ManualRead::Picker(super::super::relic_picker_ocr::Era::Omnia);
        let Some((OverlayScanStatus::RelicPicker, ManualView::Picker(view))) =
            manual_view_for_slices(read, &slices)
        else {
            panic!("expected Omnia recommendations");
        };
        assert_eq!(view.rows.len(), 2);
        assert!(view.rows.iter().any(|row| row.name.starts_with("Lith A1")));
        assert!(view.rows.iter().any(|row| row.name.starts_with("Axi B1")));
        assert!(view.rows.iter().all(|row| !row.name.starts_with("Requiem")));
    }

    #[test]
    fn reward_cue_keeps_manual_scan_and_later_sessions_can_resume() {
        let (runtime, feed) = crate::riven_overlay::test_manual_feed();
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).preferences.relic_overlay = true;
        let mut host = RivenHost::new(None, &slices, None);
        let mut state = State::default();
        host.pending = Some(Visit {
            expires: Instant::now() + Duration::from_secs(20),
            kind: VisitKind::Manual,
        });
        Arc::make_mut(&mut slices.reward).session = Some(1);
        Arc::make_mut(&mut slices.reward).phase = RewardPhase::Reading;
        assert!(host.update_automatic_sessions(&slices, &mut state, &feed, true));
        assert!(host.pending.is_some());
        host.pending = None;
        host.active = Some(Visit {
            expires: Instant::now() + Duration::from_secs(20),
            kind: VisitKind::Manual,
        });
        state.manual = Some(ManualView::Reward(
            manual_reward(vec![], None, None),
            recognize::Interface::Full,
        ));
        Arc::make_mut(&mut slices.reward).session = Some(2);
        host.update_automatic_sessions(&slices, &mut state, &feed, true);
        assert!(host.active.is_some());
        assert!(matches!(state.manual, Some(ManualView::Reward(..))));
        host.active = None;
        state.manual = None;
        Arc::make_mut(&mut slices.reward).session = Some(3);
        assert!(host.update_automatic_sessions(&slices, &mut state, &feed, true));
        assert_eq!(host.last_reward.0, Some(3));
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    fn placed_riven_survives_expired_scan_until_departure(manual: bool) {
        use crate::riven_overlay::{ManualEvidence, ManualRead, Message, Worker};

        let (runtime, feed) = crate::riven_overlay::test_manual_feed();
        let slices = feed.snapshot().slices;
        let geometry = super::super::tests::geometry(0, 1600).with_win32_window(1, 1);
        let tracked = placement::TrackedWindow {
            #[cfg(target_os = "linux")]
            hyprland_address: None,
            #[cfg(target_os = "linux")]
            foreign_toplevel: None,
            #[cfg(target_os = "linux")]
            x11_identity: None,
            #[cfg(windows)]
            win32_identity: (capture::WindowHandle::Win32 { hwnd: 1 }, Some(1)),
            logical_rect: geometry.window_logical_rect(),
            output: geometry.output().clone(),
            fullscreen: true,
            floating: false,
        };
        let mut host = RivenHost::new(None, &slices, Some(tracked.clone()));
        host.active = Some(Visit {
            expires: Instant::now() + Duration::from_secs(30),
            kind: if manual {
                VisitKind::Manual
            } else {
                VisitKind::Cycle
            },
        });
        let (worker, send) = Worker::pending_past_deadline_for_test();
        host.worker = Some(worker);
        let view = RivenView {
            single: manual,
            ..Default::default()
        };
        let message = if manual {
            Message::Manual(ManualRead::Riven(view), geometry)
        } else {
            Message::Shown(view, geometry)
        };
        send.send(message).unwrap();
        let mut state = State::default();
        let mut coordinator = OverlayCoordinator::new();
        host.update_worker(
            &mut state,
            &slices,
            Some(&tracked),
            &mut coordinator,
            &feed,
            true,
        );
        assert!(
            state.riven_view().is_some(),
            "placed Riven must survive the expired scan window"
        );
        assert!(host.worker.as_mut().unwrap().poll().is_none());

        let departure = if manual {
            Message::ManualStatus(
                OverlayScanStatus::NoSupportedScreen,
                ManualEvidence::ValidatedLoss,
            )
        } else {
            Message::Hidden
        };
        send.send(departure).unwrap();
        host.update_worker(
            &mut state,
            &slices,
            Some(&tracked),
            &mut coordinator,
            &feed,
            true,
        );
        assert!(
            state.riven_view().is_none(),
            "departure must withdraw the Riven"
        );
        drop(host);
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    #[test]
    fn automatic_riven_stays_after_scan_deadline_until_departure() {
        placed_riven_survives_expired_scan_until_departure(false);
    }

    #[test]
    fn manual_riven_stays_after_scan_deadline_until_departure() {
        placed_riven_survives_expired_scan_until_departure(true);
    }

    fn preview() -> crate::riven_chat_preview::Preview {
        crate::riven_chat_preview::Preview {
            title: "Example Critadex".into(),
            rank: Some(8),
            stats: vec![crate::riven_overlay::riven_details::StatEvidence::new(
                ::riven::cycle::parse_stats("+120% Status Chance").remove(0),
            )],
            complete: true,
            verdict: None,
        }
    }

    #[test]
    fn chat_cues_do_not_replace_manual_or_cycle_and_retire_on_close() {
        let (runtime, feed) = crate::riven_overlay::test_manual_feed();
        let mut slices = feed.snapshot().slices;
        Arc::make_mut(&mut slices.setup).preferences.riven_overlay = true;
        let now = Instant::now();
        let mut host = RivenHost::new(None, &slices, None);
        host.last_cycle = slices.riven_cycle.sequence;
        host.last_scan = slices.overlay_scan.sequence;
        let mut state = State::default();
        host.active = Some(Visit {
            expires: now + Duration::from_secs(10),
            kind: VisitKind::Manual,
        });
        Arc::make_mut(&mut slices.riven_chat).sequence = 1;
        Arc::make_mut(&mut slices.riven_chat).observed_at = Some(now);
        host.handle_cues(&slices, &mut state, &feed, true, false);
        assert_eq!(host.active.unwrap().kind, VisitKind::Manual);
        host.active = Some(Visit {
            expires: now + Duration::from_secs(10),
            kind: VisitKind::Cycle,
        });
        Arc::make_mut(&mut slices.riven_chat).sequence = 2;
        host.handle_cues(&slices, &mut state, &feed, true, false);
        assert_eq!(host.active.unwrap().kind, VisitKind::Cycle);
        host.active = None;
        Arc::make_mut(&mut slices.riven_chat).sequence = 3;
        host.handle_cues(&slices, &mut state, &feed, true, false);
        assert_eq!(host.pending.unwrap().kind, VisitKind::Chat(3));
        host.active = host.pending.take();
        state.manual = Some(ManualView::Preview(preview()));
        Arc::make_mut(&mut slices.riven_chat).sequence = 4;
        Arc::make_mut(&mut slices.riven_chat).observed_at = None;
        host.handle_cues(&slices, &mut state, &feed, true, false);
        assert!(host.active.is_none() && host.pending.is_none() && state.manual.is_none());
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    #[test]
    fn retired_chat_worker_does_not_publish_a_manual_scan_status() {
        let (runtime, feed) = crate::riven_overlay::test_manual_feed();
        let mut host = RivenHost::new(None, &feed.snapshot().slices, None);
        host.worker_chat = true;
        host.last_status = Some((host.last_scan, OverlayScanStatus::Current));
        let before = feed.snapshot().slices.overlay_scan_status.clone();
        host.finish_worker(&mut State::default(), &feed, true);
        assert_eq!(*feed.snapshot().slices.overlay_scan_status, *before);
        assert_eq!(host.last_status.unwrap().1, OverlayScanStatus::Current);
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    #[test]
    fn preview_respects_riven_preference_and_withdraws_on_validated_loss() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).preferences.riven_overlay = false;
        assert!(
            manual_view_for_slices(
                crate::riven_overlay::ManualRead::Preview(preview()),
                &slices,
            )
            .is_none()
        );
        Arc::make_mut(&mut slices.setup).preferences.riven_overlay = true;
        let (status, view) = manual_view_for_slices(
            crate::riven_overlay::ManualRead::Preview(preview()),
            &slices,
        )
        .unwrap();
        assert_eq!(status, OverlayScanStatus::RivenPreviewUngraded);
        let mut graded = preview();
        graded.stats[0].grade = Some("A".into());
        assert_eq!(
            manual_view_for_slices(crate::riven_overlay::ManualRead::Preview(graded), &slices)
                .unwrap()
                .0,
            OverlayScanStatus::RivenPreview
        );
        let mut partial = preview();
        partial.complete = false;
        assert_eq!(
            manual_view_for_slices(crate::riven_overlay::ManualRead::Preview(partial), &slices)
                .unwrap()
                .0,
            OverlayScanStatus::RivenIncomplete
        );
        let size = capture::BufferSize::new(1920, 1080);
        let hud = overlay::HudFrame::new(
            overlay::PxPoint::new(0.0, 0.0),
            overlay::PxSize::new(1920.0, 1080.0),
        );
        let list = super::super::manual::scene(size, &hud, &view, &mut CosmicText::new());
        list.validate().unwrap();
        assert!(
            list.ops()
                .iter()
                .any(|op| matches!(op, overlay::DrawOp::Text(run) if run.text == "RIVEN PREVIEW"))
        );
        let mut state = State {
            manual: Some(view),
            ..Default::default()
        };
        update_manual_status(
            &mut state,
            &slices,
            OverlayScanStatus::Scanning,
            crate::riven_overlay::ManualEvidence::NoValidatedLoss,
        );
        assert!(matches!(state.manual, Some(ManualView::Preview(_))));
        update_manual_status(
            &mut state,
            &slices,
            OverlayScanStatus::RivenIncomplete,
            crate::riven_overlay::ManualEvidence::ValidatedLoss,
        );
        assert!(state.manual.is_none());
    }

    #[test]
    fn unselected_preview_evidence_never_withdraws_a_kiosk() {
        let kiosk = KioskView {
            grid: None,
            session: 42,
            epoch: 0,
            cells: vec![],
            basket: vec![],
            total_platinum: None,
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Off,
        };
        let mut state = State {
            manual: Some(ManualView::Kiosk(kiosk.clone())),
            kiosk: Some(Arc::new(kiosk)),
            ..Default::default()
        };
        for evidence in [
            crate::riven_overlay::ManualEvidence::PreviewChanged,
            crate::riven_overlay::ManualEvidence::PreviewPending,
        ] {
            for status in [
                OverlayScanStatus::Scanning,
                OverlayScanStatus::Ambiguous,
                OverlayScanStatus::RivenIncomplete,
            ] {
                update_manual_status(&mut state, &Slices::default(), status, evidence);
                assert!(matches!(state.manual, Some(ManualView::Kiosk(_))));
                assert!(state.kiosk.is_some());
            }
        }
        state.manual = Some(ManualView::Preview(preview()));
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::RivenIncomplete,
            crate::riven_overlay::ManualEvidence::PreviewChanged,
        );
        assert!(state.manual.is_none());
        assert!(state.kiosk.is_some());
    }

    #[test]
    fn confirmed_pending_preview_withdraws_cycle_results_only() {
        let cycle = RivenView {
            single: true,
            old: vec![overlay::RivenStatView {
                text: "+120% Status Chance".into(),
                grade: Some("A".into()),
                ..Default::default()
            }],
            new: vec![],
            old_complete: true,
            new_complete: false,
            ..Default::default()
        };
        let mut state = State {
            riven: Some(cycle.clone()),
            manual: Some(ManualView::Riven(cycle)),
            ..Default::default()
        };
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::Scanning,
            crate::riven_overlay::ManualEvidence::PreviewPending,
        );
        assert!(state.manual.is_none());
        assert!(state.riven.is_none());
        state.manual = Some(ManualView::Preview(preview()));
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::Scanning,
            crate::riven_overlay::ManualEvidence::PreviewPending,
        );
        assert!(matches!(state.manual, Some(ManualView::Preview(_))));
    }

    #[test]
    fn pending_preview_withdraws_previous_relic_picker() {
        let mut state = State {
            manual: Some(ManualView::Picker(overlay::RelicPickerView {
                era: "Omnia".into(),
                rows: vec![],
                note: None,
            })),
            ..Default::default()
        };
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::Scanning,
            crate::riven_overlay::ManualEvidence::PreviewPending,
        );
        assert!(state.manual.is_none());
    }

    #[test]
    fn queued_disabled_preview_does_not_retire_shared_kiosk_or_bypass_geometry() {
        let (runtime, feed) = crate::riven_overlay::test_manual_feed();
        let stale_slices = feed.snapshot().slices;
        runtime.dispatch(runtime::access::AccessIntent::SetRivenOverlay(false));
        let deadline = Instant::now() + Duration::from_secs(30);
        while feed.snapshot().slices.setup.preferences.riven_overlay {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        runtime.dispatch(runtime::OverlayIntent::ScanScreen);
        while feed.snapshot().slices.overlay_scan.requested_at.is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let geometry = super::super::tests::geometry(0, 1600).with_win32_window(1, 1);
        let tracked = placement::TrackedWindow {
            #[cfg(target_os = "linux")]
            hyprland_address: None,
            #[cfg(target_os = "linux")]
            foreign_toplevel: None,
            #[cfg(target_os = "linux")]
            x11_identity: None,
            #[cfg(windows)]
            win32_identity: (capture::WindowHandle::Win32 { hwnd: 1 }, Some(1)),
            logical_rect: geometry.window_logical_rect(),
            output: geometry.output().clone(),
            fullscreen: true,
            floating: false,
        };
        let kiosk = KioskView {
            grid: None,
            session: 42,
            epoch: 0,
            cells: vec![],
            basket: vec![],
            total_platinum: None,
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Off,
        };
        let mut state = State {
            manual: Some(ManualView::Kiosk(kiosk)),
            ..Default::default()
        };
        let mut host = RivenHost::new(None, &stale_slices, Some(tracked.clone()));
        let (worker, send) = crate::riven_overlay::Worker::pending_for_test();
        host.worker = Some(worker);
        send.send(crate::riven_overlay::Message::Manual(
            crate::riven_overlay::ManualRead::Preview(preview()),
            geometry,
        ))
        .unwrap();
        let mut coordinator = OverlayCoordinator::new();
        host.update_worker(
            &mut state,
            &stale_slices,
            Some(&tracked),
            &mut coordinator,
            &feed,
            true,
        );
        assert!(matches!(state.manual, Some(ManualView::Kiosk(_))));
        assert!(host.worker.is_some());
        #[cfg(target_os = "linux")]
        let mismatch = super::super::tests::geometry(10, 1600);
        #[cfg(windows)]
        let mismatch = super::super::tests::geometry(0, 1600).with_win32_window(2, 1);
        send.send(crate::riven_overlay::Message::Manual(
            crate::riven_overlay::ManualRead::Preview(preview()),
            mismatch,
        ))
        .unwrap();
        host.update_worker(
            &mut state,
            &stale_slices,
            Some(&tracked),
            &mut coordinator,
            &feed,
            true,
        );
        assert!(
            state.manual.is_none(),
            "a geometry mismatch still invalidates the visit"
        );
        drop(host);
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    #[test]
    fn scanning_preserves_a_riven_only_until_the_reader_confirms_departure() {
        use crate::riven_overlay::ManualEvidence;
        let mut state = State {
            manual: Some(ManualView::Riven(RivenView {
                single: false,
                old: vec![],
                new: vec![],
                old_complete: true,
                new_complete: true,
                ..Default::default()
            })),
            ..Default::default()
        };
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::Scanning,
            ManualEvidence::NoValidatedLoss,
        );
        assert!(matches!(state.manual, Some(ManualView::Riven(_))));
        update_manual_status(
            &mut state,
            &Slices::default(),
            OverlayScanStatus::NoSupportedScreen,
            ManualEvidence::ValidatedLoss,
        );
        assert!(state.manual.is_none());
    }

    #[test]
    fn finished_worker_is_hidden_even_if_terminal_message_arrives_after_poll() {
        let mut host = RivenHost::new(None, &Slices::default(), None);
        let (worker, sender) = crate::riven_overlay::Worker::finished_for_test();
        host.worker = Some(worker);
        let mut state = State {
            riven: Some(RivenView {
                single: false,
                old: vec![],
                new: vec![],
                old_complete: true,
                new_complete: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(host.worker.as_mut().unwrap().poll().is_none());
        sender.send(crate::riven_overlay::Message::Hidden).unwrap();
        assert!(matches!(
            host.next_worker_message().0,
            Some(crate::riven_overlay::Message::Hidden)
        ));
        assert!(host.next_worker_message().1);
        host.reap_finished(&mut state);
        assert!(state.riven.is_none());
        assert!(host.worker.is_none());
    }
}
