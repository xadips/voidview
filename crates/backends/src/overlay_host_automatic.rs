//! Reward and kiosk session synchronization for the shared overlay host.

use super::*;
use overlay::{OverlayReceiver, OverlaySender, Wake};
use runtime::access::Preferences;

pub(super) struct AutomaticViews {
    tx: OverlaySender,
    rx: OverlayReceiver,
    show_kiosk: bool,
    last_reward: RewardSlice,
    pub(super) kiosk: kiosk::KioskTracker,
    pub(super) reward_interface: Option<recognize::Interface>,
    catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    rewards: Option<Vec<RewardCatalogEntry>>,
    last_prices: Option<Arc<PriceTable>>,
    evidence: reward::EvidenceSources,
    previous_preferences: Preferences,
}

impl AutomaticViews {
    pub(super) fn new(wake: Arc<dyn Wake>, show_kiosk: bool, preferences: Preferences) -> Self {
        let (tx, rx) = overlay::channel(wake);
        Self {
            tx,
            rx,
            show_kiosk,
            last_reward: RewardSlice::default(),
            kiosk: kiosk::KioskTracker::default(),
            reward_interface: None,
            catalog: None,
            rewards: None,
            last_prices: None,
            evidence: reward::EvidenceSources::default(),
            previous_preferences: preferences,
        }
    }

    pub(super) fn clear_window_views(&mut self, state: &mut State) {
        state.superseded_reward = None;
        state.superseded_kiosk = None;
        self.clear_reward(state);
        self.clear_kiosk(state);
    }

    #[cfg(any(windows, test))]
    pub(super) fn validate_window_evidence(
        &mut self,
        state: &mut State,
        slices: &Slices,
        identity: Option<(u64, u32)>,
    ) {
        let reward_matches = identity.is_some() && slices.reward.win32_window == identity;
        let kiosk_matches = identity.is_some()
            && slices
                .kiosk
                .geometry
                .as_ref()
                .and_then(capture::FrameGeometry::win32_window)
                == identity
            && slices
                .kiosk
                .settled_geometry
                .as_ref()
                .and_then(capture::FrameGeometry::win32_window)
                == identity;
        self.set_verified(state, slices, reward_matches, kiosk_matches);
    }

    #[cfg(target_os = "linux")]
    pub(super) fn validate_portal_evidence(
        &mut self,
        state: &mut State,
        slices: &Slices,
        portal: &crate::portal::DesktopPortal,
    ) {
        let matches = |geometry: Option<&capture::FrameGeometry>| {
            geometry.is_some_and(|geometry| portal.matches(geometry))
        };
        self.set_verified(
            state,
            slices,
            matches(slices.reward.window_geometry.as_deref()),
            matches(slices.kiosk.geometry.as_ref())
                && matches(slices.kiosk.settled_geometry.as_ref()),
        );
    }

    #[cfg(target_os = "linux")]
    pub(super) fn validate_sway_evidence(
        &mut self,
        state: &mut State,
        slices: &Slices,
        tracked: Option<&placement::TrackedWindow>,
    ) {
        let matches = |geometry: Option<&capture::FrameGeometry>| {
            geometry.zip(tracked).is_some_and(|(geometry, window)| {
                crate::overlay_host_sway::matches(geometry, window)
            })
        };
        self.set_verified(
            state,
            slices,
            matches(slices.reward.window_geometry.as_deref()),
            matches(slices.kiosk.geometry.as_ref())
                && matches(slices.kiosk.settled_geometry.as_ref()),
        );
    }

    #[cfg(target_os = "linux")]
    pub(super) fn validate_x11_evidence(
        &mut self,
        state: &mut State,
        slices: &Slices,
        tracked: Option<&placement::TrackedWindow>,
    ) {
        let matches = |geometry: Option<&capture::FrameGeometry>| {
            geometry
                .zip(tracked)
                .is_some_and(|(geometry, window)| window.matches_x11(geometry))
        };
        self.set_verified(
            state,
            slices,
            matches(slices.reward.window_geometry.as_deref()),
            matches(slices.kiosk.geometry.as_ref())
                && matches(slices.kiosk.settled_geometry.as_ref()),
        );
    }

    fn set_verified(
        &mut self,
        state: &mut State,
        slices: &Slices,
        reward_matches: bool,
        kiosk_matches: bool,
    ) {
        state.unverified_window_sessions = (
            slices.reward.session.filter(|_| !reward_matches),
            slices.kiosk.session.filter(|_| !kiosk_matches),
        );
        if !reward_matches {
            self.clear_reward(state);
        }
        if !kiosk_matches {
            self.clear_kiosk(state);
        }
    }

    fn clear_reward(&mut self, state: &mut State) {
        self.last_reward = RewardSlice::default();
        self.reward_interface = None;
        state.reward = None;
        state.reward_presence = Presence::default();
        state.deadline = None;
        state.restore_reward = false;
    }

    fn clear_kiosk(&mut self, state: &mut State) {
        self.kiosk = kiosk::KioskTracker::default();
        state.invalidate_kiosk();
        state.restore_kiosk = false;
    }

    pub(super) fn sync(
        &mut self,
        state: &mut State,
        slices: &Slices,
        coordinator: &mut OverlayCoordinator,
        now: Instant,
        preview: bool,
    ) -> bool {
        let data = &slices.collection.overlay_data;
        let catalog_changed = !same_arc(&self.catalog, &data.catalog);
        let prices_changed = !same_arc(&self.last_prices, &data.prices);
        if catalog_changed {
            self.catalog = data.catalog.clone();
            self.rewards = self.catalog.as_ref().map(|index| index.reward_entries());
        }
        if prices_changed {
            self.last_prices = data.prices.clone();
        }
        let prices = data.prices.as_deref();
        let preferences = slices.setup.preferences;
        let evidence_changed = self
            .evidence
            .changed(slices, self.previous_preferences.mastery_marks);
        let reward_changed = preferences.relic_overlay != self.previous_preferences.relic_overlay;
        let kiosk_changed = preferences.kiosk_overlay != self.previous_preferences.kiosk_overlay;
        if preferences.relic_overlay
            && !state.reward_superseded(slices.reward.session)
            && (*slices.reward != self.last_reward
                || catalog_changed
                || prices_changed
                || evidence_changed
                || preview
                || reward_changed
                || state.restore_reward)
        {
            self.reward_interface = sync_reward(&self.tx, slices, prices, self.rewards.as_deref());
            self.last_reward = (*slices.reward).clone();
            state.restore_reward = false;
        }
        if self.show_kiosk
            && preferences.kiosk_overlay
            && self
                .kiosk
                .should_sync(state, &slices.kiosk, prices_changed || kiosk_changed)
        {
            if let Some(geometry) = &slices.kiosk.geometry {
                coordinator.set_frame_geometry(geometry.clone());
            }
            self.kiosk.sync(
                state,
                &self.tx,
                &slices.kiosk,
                prices,
                prices_changed || kiosk_changed,
            );
        }
        for command in self.rx.drain() {
            state.apply(command, now);
        }
        state.withdraw_disabled_reward(preferences.relic_overlay);
        if !preferences.kiosk_overlay {
            self.kiosk.disabled(state, &slices.kiosk);
        }
        self.previous_preferences = preferences;
        evidence_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoWake;
    impl Wake for NoWake {
        fn wake(&self) {}
    }

    const A: (u64, u32) = (100, 1);
    const B: (u64, u32) = (200, 2);

    fn views(reward: (u64, u32), current: (u64, u32), settled: (u64, u32)) -> Slices {
        let mut kiosk = super::super::tests::kiosk();
        kiosk.geometry = kiosk
            .geometry
            .take()
            .map(|g| g.with_win32_window(current.0, current.1));
        kiosk.settled_geometry = kiosk
            .settled_geometry
            .take()
            .map(|g| g.with_win32_window(settled.0, settled.1));
        Slices {
            reward: Arc::new(RewardSlice {
                session: Some(1),
                phase: RewardPhase::Resolved,
                interface: Some("full".into()),
                win32_window: Some(reward),
                ..Default::default()
            }),
            kiosk: Arc::new(kiosk),
            ..Default::default()
        }
    }

    fn update(
        automatic: &mut AutomaticViews,
        state: &mut State,
        slices: &Slices,
        focused: Option<(u64, u32)>,
    ) {
        automatic.validate_window_evidence(state, slices, focused);
        automatic.sync(
            state,
            slices,
            &mut OverlayCoordinator::new(),
            Instant::now(),
            false,
        );
    }

    #[test]
    fn matching_startup_and_closing_withdraws_before_focus_switch() {
        let mut slices = views(A, A, A);
        let mut automatic = AutomaticViews::new(Arc::new(NoWake), true, slices.setup.preferences);
        let mut state = State::default();

        update(&mut automatic, &mut state, &slices, Some(A));
        assert!(state.reward.is_some() && state.kiosk.is_some());

        Arc::make_mut(&mut slices.kiosk).state = KioskState::Closing;
        update(&mut automatic, &mut state, &slices, Some(A));
        assert!(state.kiosk.is_none());

        update(&mut automatic, &mut state, &slices, Some(B));
        assert!(state.reward.is_none() && state.kiosk.is_none());
    }

    #[test]
    fn both_kiosk_geometries_must_match_and_same_session_can_revalidate() {
        let slices = views(B, A, B);
        let mut automatic = AutomaticViews::new(Arc::new(NoWake), true, slices.setup.preferences);
        let mut state = State::default();
        update(&mut automatic, &mut state, &slices, Some(A));
        assert!(state.reward.is_none() && state.kiosk.is_none());

        // A manual Riven result may withdraw current automatic views without suppressing a later
        // read from the legitimate window under a session that was never authorized here.
        state.withdraw_automatic(&slices);
        let slices = views(A, B, A);
        update(&mut automatic, &mut state, &slices, Some(A));
        assert!(state.reward.is_some() && state.kiosk.is_none());

        let slices = views(A, A, A);
        update(&mut automatic, &mut state, &slices, Some(A));
        assert!(state.reward.is_some() && state.kiosk.is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_requires_the_current_client_for_reward_and_both_kiosk_reads() {
        let mut slices = views(A, A, A);
        let kiosk = Arc::make_mut(&mut slices.kiosk);
        let geometry = kiosk.geometry.take().unwrap().with_x11_window(100, Some(1));
        kiosk.geometry = Some(geometry.clone());
        kiosk.settled_geometry = Some(geometry.clone().with_x11_window(200, Some(2)));
        Arc::make_mut(&mut slices.reward).window_geometry = Some(Arc::new(geometry.clone()));
        let mut window = placement::TrackedWindow::from_x11(capture::GameWindow {
            handle: capture::WindowHandle::X11 { window: 100 },
            app_id: "Warframe".into(),
            title: "Warframe".into(),
            pid: Some(1),
            logical_rect: geometry.window_logical_rect(),
            output: geometry.output().clone(),
            fullscreen: false,
        })
        .unwrap();
        let mut automatic = AutomaticViews::new(Arc::new(NoWake), true, slices.setup.preferences);
        let mut state = State::default();

        automatic.validate_x11_evidence(&mut state, &slices, Some(&window));
        assert_eq!(
            state.unverified_window_sessions,
            (None, slices.kiosk.session)
        );

        Arc::make_mut(&mut slices.kiosk).settled_geometry = Some(geometry);
        automatic.validate_x11_evidence(&mut state, &slices, Some(&window));
        assert_eq!(state.unverified_window_sessions, (None, None));

        window.logical_rect.x += 1;
        automatic.validate_x11_evidence(&mut state, &slices, Some(&window));
        assert_eq!(
            state.unverified_window_sessions,
            (slices.reward.session, slices.kiosk.session)
        );
    }

    #[test]
    fn temporary_blur_does_not_restart_the_reward_deadline() {
        let slices = views(A, A, A);
        let mut automatic = AutomaticViews::new(Arc::new(NoWake), true, slices.setup.preferences);
        let mut state = State::default();
        let mut last_window_identity = None;
        update(&mut automatic, &mut state, &slices, last_window_identity);
        assert!(state.reward.is_none() && state.kiosk.is_none());

        assert!(!platform_host::window_replaced(
            &mut last_window_identity,
            Some(A)
        ));
        update(&mut automatic, &mut state, &slices, last_window_identity);
        let deadline = state.deadline.unwrap();

        assert!(!platform_host::window_replaced(
            &mut last_window_identity,
            None
        ));
        update(&mut automatic, &mut state, &slices, last_window_identity);
        assert_eq!(state.deadline, Some(deadline));
        state.step(deadline);
        assert_eq!(state.expired_session, slices.reward.session);

        assert!(!platform_host::window_replaced(
            &mut last_window_identity,
            Some(A)
        ));
        update(&mut automatic, &mut state, &slices, last_window_identity);
        assert_eq!(state.deadline, None);
        assert_eq!(state.expired_session, slices.reward.session);
    }
}
