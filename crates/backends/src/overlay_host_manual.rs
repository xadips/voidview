//! Reuse the automatic overlay scenes for one validated manual result.
use super::*;
use capture::{BufferSize, FrameGeometry};
use overlay::HudFrame;
use runtime::overlay::OverlayScanStatus;

pub(super) fn manual_view(
    read: crate::riven_overlay::ManualRead,
    feed: &OverlayFeed,
) -> Option<(OverlayScanStatus, ManualView)> {
    let slices = feed.snapshot().slices;
    manual_view_for_slices(read, &slices)
}

pub(super) fn manual_view_for_slices(
    read: crate::riven_overlay::ManualRead,
    slices: &Slices,
) -> Option<(OverlayScanStatus, ManualView)> {
    let preferences = slices.setup.preferences;
    let prices = slices.collection.overlay_data.prices.as_deref();
    match read {
        crate::riven_overlay::ManualRead::Preview(view) if preferences.riven_overlay => {
            let status = if !view.complete {
                OverlayScanStatus::RivenIncomplete
            } else if view.stats.iter().any(|stat| stat.grade.is_none()) {
                OverlayScanStatus::RivenPreviewUngraded
            } else {
                OverlayScanStatus::RivenPreview
            };
            Some((status, ManualView::Preview(view)))
        }
        crate::riven_overlay::ManualRead::Riven(view) if preferences.riven_overlay => {
            let status = if !view.old_complete || (!view.single && !view.new_complete) {
                OverlayScanStatus::RivenIncomplete
            } else if view.old.iter().all(|stat| stat.grade.is_none())
                || (!view.single && view.new.iter().all(|stat| stat.grade.is_none()))
            {
                OverlayScanStatus::RivenUngraded
            } else if view.single {
                OverlayScanStatus::Current
            } else {
                OverlayScanStatus::Comparison
            };
            Some((status, ManualView::Riven(view)))
        }
        crate::riven_overlay::ManualRead::Reward(cards, interface) if preferences.relic_overlay => {
            let entries = slices
                .collection
                .overlay_data
                .catalog
                .as_ref()
                .map(|catalog| catalog.reward_entries());
            let mut view = manual_reward(cards, prices, entries.as_deref());
            populate_reward_evidence(&mut view, slices);
            Some((
                OverlayScanStatus::Reward,
                ManualView::Reward(view, interface),
            ))
        }
        crate::riven_overlay::ManualRead::Picker(era)
            if preferences.relic_overlay && slices.setup.mode.policy().acquire_inventory =>
        {
            let view = super::relic_picker::project_view(
                era,
                &slices.collection,
                &slices.relic_picker.spends,
            )?;
            Some((OverlayScanStatus::RelicPicker, ManualView::Picker(view)))
        }
        crate::riven_overlay::ManualRead::Kiosk(read) if preferences.kiosk_overlay => Some((
            OverlayScanStatus::Kiosk,
            ManualView::Kiosk(manual_kiosk(read, prices)),
        )),
        _ => None,
    }
}

impl State {
    // Keep obsolete log sessions withdrawn even after the manual scene departs. A session may
    // already exist in the runtime while its first validated view is still being acquired.
    pub(super) fn supersede_automatic(
        &mut self,
        slices: &Slices,
        manual: &ManualView,
        geometry: &FrameGeometry,
    ) {
        let same_reward = match manual {
            ManualView::Reward(_, interface) => {
                slices.reward.session.is_some()
                    && !matches!(slices.reward.phase, RewardPhase::Idle | RewardPhase::Armed)
                    && slices
                        .reward
                        .interface
                        .as_deref()
                        .is_none_or(|name| reward_layout(Some(name)) == Some(*interface))
            }
            _ => false,
        };
        let same_kiosk = matches!(manual, ManualView::Kiosk(_))
            && slices.kiosk.session.is_some()
            && slices.kiosk.state == KioskState::Open
            && slices
                .kiosk
                .interface
                .as_deref()
                .is_none_or(|mode| mode == "full")
            && slices
                .kiosk
                .geometry
                .as_ref()
                .is_none_or(|candidate| candidate == geometry);
        if same_reward {
            if slices.reward.session == self.superseded_reward
                && slices.reward.session != self.unverified_window_sessions.0
            {
                self.superseded_reward = None;
                self.restore_reward = true;
            }
        } else {
            self.withdraw_reward(slices);
        }
        if same_kiosk {
            if slices.kiosk.session == self.superseded_kiosk
                && slices.kiosk.session != self.unverified_window_sessions.1
            {
                self.superseded_kiosk = None;
                self.restore_kiosk = true;
            }
        } else {
            self.withdraw_kiosk(slices);
        }
    }

    pub(super) fn withdraw_automatic(&mut self, slices: &Slices) {
        self.withdraw_reward(slices);
        self.withdraw_kiosk(slices);
    }

    fn withdraw_reward(&mut self, slices: &Slices) {
        if let Some(session) = slices
            .reward
            .session
            .or_else(|| self.reward.as_ref().map(|view| view.session))
            && self.unverified_window_sessions.0 != Some(session)
        {
            self.superseded_reward = Some(session);
        }
        self.reward = None;
        self.reward_presence = Presence::default();
        self.deadline = None;
        self.restore_reward = false;
    }

    fn withdraw_kiosk(&mut self, slices: &Slices) {
        if let Some(session) = slices
            .kiosk
            .session
            .or_else(|| self.kiosk.as_ref().map(|view| view.session))
            && self.unverified_window_sessions.1 != Some(session)
        {
            self.superseded_kiosk = Some(session);
        }
        self.invalidate_kiosk();
        self.restore_kiosk = false;
    }

    pub(super) fn reward_superseded(&self, session: Option<u64>) -> bool {
        session.is_some()
            && (session == self.superseded_reward || session == self.unverified_window_sessions.0)
    }

    pub(super) fn kiosk_superseded(&self, session: Option<u64>) -> bool {
        session.is_some()
            && (session == self.superseded_kiosk || session == self.unverified_window_sessions.1)
    }
}

pub(super) fn scene(
    size: BufferSize,
    hud: &HudFrame,
    view: &ManualView,
    measure: &mut CosmicText,
) -> DrawList {
    match view {
        ManualView::Reward(view, interface) => {
            reward_scene(size, &hud.with_interface(*interface), view, 1.0, measure)
        }
        ManualView::Picker(view) => overlay::relic_picker_scene(size, *hud, view, measure),
        ManualView::Kiosk(view) => kiosk_scene(size, hud, view, KioskFrame::settled(view), measure),
        ManualView::Riven(view) => riven_scene(size, hud, view, measure),
        ManualView::Preview(view) => {
            let stats: Vec<_> = view.stats.iter().map(|stat| stat.view()).collect();
            overlay::riven_preview_scene(
                size,
                hud,
                &overlay::RivenPreview {
                    title: Some(&view.title),
                    rank: view.rank,
                    stats: &stats,
                    complete: view.complete,
                    verdict: view.verdict.as_deref(),
                },
                measure,
            )
        }
    }
}

pub(super) fn manual_reward(
    observations: Vec<recognize::reward::RewardObservation>,
    table: Option<&PriceTable>,
    entries: Option<&[RewardCatalogEntry]>,
) -> RewardView {
    let count = observations.len() as u8;
    let mut view = RewardView {
        session: 0,
        cards_on_screen: count,
        cards: observations
            .into_iter()
            .map(|card| RewardCardView {
                platinum: price(table, &card.name),
                ducats: reward_ducats(entries, &card.name),
                name: card.name,
                confidence: card.confidence,
                owned: 0,
                ownership_verified: false,
                mastery: None,
            })
            .collect(),
        best_platinum: None,
        best_ducats: None,
        ownership_verified: false,
    };
    // The manual scanner checks a two-, three- or four-card layout and reads every slot in order;
    // any failed slot rejects the whole scan (manual_overlay::reward_read).
    crown_rewards(&mut view, matches!(count, 2..=4));
    view
}

pub(super) fn manual_kiosk(
    read: runtime::kiosk_poller::KioskRead,
    table: Option<&PriceTable>,
) -> KioskView {
    let cells = read
        .cells
        .into_iter()
        .filter_map(|cell| {
            Some(KioskCell {
                col: u8::try_from(cell.col).ok()?,
                row: u8::try_from(cell.row).ok()?,
                platinum: price(table, &cell.name),
                name: cell.name,
                mastery: None,
            })
            .filter(|cell| cell.platinum.is_some())
        })
        .collect();
    let basket: Vec<_> = read
        .basket
        .into_iter()
        .filter_map(|row| {
            Some(BasketChip {
                index: u8::try_from(row.index).ok()?,
                platinum: price(table, &row.name).map(|value| value.saturating_mul(row.quantity)),
                name: row.name,
            })
        })
        .collect();
    let total_platinum = basket.iter().try_fold(0u32, |total, chip| {
        chip.platinum.map(|value| total.saturating_add(value))
    });
    KioskView {
        grid: read.grid,
        session: 0,
        epoch: 0,
        cells,
        basket,
        total_platinum,
        scroll_dy: read.scroll_dy as f32,
        mastery: KioskMasteryStatus::Off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reward(session: u64) -> Arc<RewardView> {
        Arc::new(RewardView {
            session,
            cards_on_screen: 2,
            cards: vec![],
            best_platinum: None,
            best_ducats: None,
            ownership_verified: false,
        })
    }

    fn kiosk(session: u64) -> Arc<KioskView> {
        Arc::new(KioskView {
            grid: None,
            session,
            epoch: 0,
            cells: vec![],
            basket: vec![],
            total_platinum: None,
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Off,
        })
    }

    #[test]
    fn verified_manual_visit_supersedes_visible_and_still_acquiring_sessions() {
        let now = Instant::now();
        let geometry = super::super::tests::geometry(0, 1600);
        let manual = ManualView::Reward((*reward(99)).clone(), recognize::Interface::Full);
        for already_visible in [false, true] {
            let mut state = State::default();
            if already_visible {
                state.apply(
                    OverlayCommand::Show(OverlayContent::Reward(reward(10))),
                    now,
                );
                state.apply(OverlayCommand::Show(OverlayContent::Kiosk(kiosk(20))), now);
            }
            let slices = Slices {
                reward: Arc::new(RewardSlice {
                    session: Some(10),
                    ..Default::default()
                }),
                kiosk: Arc::new(KioskSlice {
                    session: Some(20),
                    ..Default::default()
                }),
                ..Default::default()
            };
            state.supersede_automatic(&slices, &manual, &geometry);
            assert!(!state.reward_presence.is_visible() && !state.kiosk_motion.is_visible());
            // Old results can arrive after the manual view has departed.
            state.apply(
                OverlayCommand::Show(OverlayContent::Reward(reward(10))),
                now,
            );
            state.apply(OverlayCommand::Show(OverlayContent::Kiosk(kiosk(20))), now);
            assert!(state.reward.is_none() && state.kiosk.is_none());
            assert!(state.reward_superseded(Some(10)) && state.kiosk_superseded(Some(20)));
            state.apply(
                OverlayCommand::Show(OverlayContent::Reward(reward(11))),
                now,
            );
            state.apply(OverlayCommand::Show(OverlayContent::Kiosk(kiosk(21))), now);
            assert_eq!(state.reward.as_ref().map(|view| view.session), Some(11));
            assert_eq!(state.kiosk.as_ref().map(|view| view.session), Some(21));
            assert!(!state.reward_superseded(Some(11)) && !state.kiosk_superseded(Some(21)));
        }
    }

    #[test]
    fn matching_scenes_retain_their_lifecycle_and_can_restore_a_superseded_session() {
        let now = Instant::now();
        let geometry = super::super::tests::geometry(0, 1600);
        let mut slices = Slices {
            reward: Arc::new(RewardSlice {
                session: Some(10),
                phase: RewardPhase::Resolved,
                interface: Some("full".into()),
                ..Default::default()
            }),
            kiosk: Arc::new(KioskSlice {
                session: Some(20),
                state: KioskState::Open,
                geometry: Some(geometry.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let manual_reward = ManualView::Reward((*reward(99)).clone(), recognize::Interface::Full);
        let manual_kiosk = ManualView::Kiosk((*kiosk(99)).clone());
        let mut state = State::default();
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(reward(10))),
            now,
        );
        state.apply(OverlayCommand::Show(OverlayContent::Kiosk(kiosk(20))), now);
        let deadline = state.deadline;
        state.supersede_automatic(&slices, &manual_reward, &geometry);
        assert_eq!(state.reward.as_ref().map(|v| v.session), Some(10));
        assert_eq!(
            state.deadline, deadline,
            "manual scan must not restart reward lifetime"
        );
        assert!(state.kiosk.is_none() && state.kiosk_superseded(Some(20)));

        // A later verified kind change restores the still-current matching session.
        state.supersede_automatic(&slices, &manual_kiosk, &geometry);
        assert!(!state.kiosk_superseded(Some(20)) && state.restore_kiosk);
        assert!(state.reward_superseded(Some(10)) && state.reward.is_none());
        state.supersede_automatic(&slices, &manual_reward, &geometry);
        assert!(!state.reward_superseded(Some(10)) && state.restore_reward);
        assert!(state.kiosk_superseded(Some(20)));

        Arc::make_mut(&mut slices.kiosk).geometry = Some(super::super::tests::geometry(1, 1600));
        state.supersede_automatic(&slices, &manual_kiosk, &geometry);
        assert!(
            state.kiosk_superseded(Some(20)),
            "different geometry cannot restore kiosk"
        );
        Arc::make_mut(&mut slices.reward).interface = Some("legacy".into());
        state.supersede_automatic(&slices, &manual_reward, &geometry);
        assert!(
            state.reward_superseded(Some(10)),
            "different interface cannot restore reward"
        );
        Arc::make_mut(&mut slices.reward).interface = None;
        Arc::make_mut(&mut slices.reward).phase = RewardPhase::Reading;
        state.supersede_automatic(&slices, &manual_reward, &geometry);
        assert!(
            !state.reward_superseded(Some(10)) && state.restore_reward,
            "a same-screen reward still acquiring its interface may complete"
        );
        Arc::make_mut(&mut slices.kiosk).geometry = Some(geometry.clone());
        Arc::make_mut(&mut slices.kiosk).interface = Some("legacy".into());
        state.supersede_automatic(&slices, &manual_kiosk, &geometry);
        assert!(
            state.kiosk_superseded(Some(20)),
            "incompatible kiosk interface"
        );
        Arc::make_mut(&mut slices.kiosk).geometry = None;
        Arc::make_mut(&mut slices.kiosk).interface = None;
        state.supersede_automatic(&slices, &manual_kiosk, &geometry);
        assert!(
            !state.kiosk_superseded(Some(20)) && state.restore_kiosk,
            "a same-screen kiosk still acquiring geometry may complete"
        );
    }
}
