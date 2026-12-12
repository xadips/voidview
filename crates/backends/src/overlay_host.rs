//! Runtime-owned host for reward and kiosk overlays.

use crate::same_arc;
use overlay::{
    BasketChip, ContentKind, CosmicText, Damage, DrawList, HideReason, KioskCell, KioskFrame,
    KioskMasteryStatus, KioskMotion, KioskView, OverlayCommand, OverlayContent, OverlaySurface,
    Placement, Presence, RewardCardView, RewardView, RivenView, SurfaceError, kiosk_scene,
    reward_scene, riven_scene,
};
use placement::OverlayCoordinator;
use runtime::{
    BackendError, CancelToken, HealthState, Slices,
    kiosk_poller::{KioskSlice, KioskState},
    overlay::{OverlayBackend, OverlayFeed},
    reward_session::{RewardPhase, RewardSlice},
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use warframe_acquisition::{PriceTable, RewardCatalogEntry};

#[path = "overlay_host_automatic.rs"]
mod automatic;
use automatic::AutomaticViews;
#[path = "overlay_host_kiosk.rs"]
mod kiosk;
#[path = "overlay_host_manual.rs"]
mod manual;
use manual::{manual_kiosk, manual_reward};
#[path = "overlay_host_platform.rs"]
mod platform_host;
#[path = "overlay_host_relic_picker.rs"]
mod relic_picker;
#[path = "overlay_host_relic_picker_ocr.rs"]
mod relic_picker_ocr;
use platform_host::{HostSurface, HostTracker, start_host};
#[path = "overlay_host_reward.rs"]
mod reward;
#[path = "overlay_host_riven.rs"]
mod riven;
use reward::{crown_rewards, populate_reward_evidence, reward_ducats};
#[cfg(test)]
#[path = "overlay_host_reward_tests.rs"]
mod reward_tests;

#[cfg(test)]
use kiosk::{settled_read_changed, viewport_changed};

const REWARD_TIMEOUT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(25);

/// Whether a running host stopped normally or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostExit {
    Completed,
    Failed,
}

/// Optional diagnostics run on the host worker, except the nonblocking startup-failure callback.
pub trait Observer: Send + Sync {
    fn started(&self) {}
    /// Must not block: this can be called by the runtime core after a worker spawn failure.
    fn startup_failed(&self) {}
    fn slices(&self, _reward: &RewardSlice, _kiosk: &KioskSlice, _now: Instant) {}
    /// Return true to watch this frame's callback.
    fn presented(&self, _reward: bool, _kiosk: bool, _session: Option<u64>, _now: Instant) -> bool {
        false
    }
    fn frame_callback(&self, _at: Instant) {}
    fn visibility(&self, _reward: bool, _kiosk: bool, _mapped: bool) {}
    fn riven_visibility(&self, _visible: bool, _mapped: bool) {}
    fn riven_presented(&self, _graded: bool) {}
    fn relic_picker_opened(&self, _source: runtime::LogSource) {}
    /// The rendered picker era, or None when the panel has been withdrawn.
    fn relic_picker_presented(&self, _era: Option<&'static str>) {}
    fn stopped(&self, _exit: HostExit) {}
}

/// Default host with no diagnostics.
pub struct OverlayHost {
    observer: Option<Arc<dyn Observer>>,
    preview: AtomicBool,
    show_kiosk: bool,
    riven: Option<Arc<crate::riven_overlay::Config>>,
    relic_picker: Option<Arc<relic_picker_ocr::Config>>,
    #[cfg(target_os = "linux")]
    portal: Option<Arc<crate::portal::DesktopPortal>>,
}
impl OverlayHost {
    pub fn new(observer: Option<Arc<dyn Observer>>) -> Self {
        Self {
            observer,
            preview: AtomicBool::new(false),
            show_kiosk: true,
            riven: None,
            relic_picker: None,
            #[cfg(target_os = "linux")]
            portal: None,
        }
    }

    /// Enable the app's log-gated Riven comparison, using the same paths and monitor options.
    pub fn with_riven(mut self, paths: &platform::paths::Paths, options: &crate::Options) -> Self {
        self.riven = Some(Arc::new(crate::riven_overlay::Config::new(paths, options)));
        #[cfg(target_os = "linux")]
        {
            self.portal = options.desktop_portal.clone();
        }
        self
    }

    /// Limit a reward-latency check to reward rendering.
    #[cfg(all(test, target_os = "linux", feature = "live-checks"))]
    pub fn reward_only(mut self) -> Self {
        self.show_kiosk = false;
        self
    }
}

struct StopNotification<'a> {
    observer: Option<&'a dyn Observer>,
    completed: bool,
}

impl Drop for StopNotification<'_> {
    fn drop(&mut self) {
        if let Some(observer) = self.observer {
            observer.stopped(if self.completed {
                HostExit::Completed
            } else {
                HostExit::Failed
            });
        }
    }
}

fn unavailable(error: impl std::fmt::Display) -> BackendError {
    BackendError::Unavailable(format!("overlay unavailable: {error}").into())
}

fn surface_failure(error: SurfaceError) -> BackendError {
    match error {
        SurfaceError::Cancelled => BackendError::Cancelled,
        other => unavailable(other),
    }
}

impl OverlayBackend for OverlayHost {
    fn startup_failed(&self) {
        if let Some(observer) = &self.observer {
            observer.startup_failed();
        }
    }
    fn preview_reward(&self) {
        self.preview.store(true, Ordering::Release);
    }
    fn run(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError> {
        self.observed_run(cancel, || {
            #[cfg(target_os = "linux")]
            let started = self.portal.as_ref().map_or_else(
                || start_host(cancel),
                |portal| platform_host::start_portal_host(cancel, Arc::clone(portal)),
            );
            #[cfg(windows)]
            let started = start_host(cancel);
            let (surface, tracker) = match started {
                Ok(pair) => pair,
                Err(error) => {
                    ready(Err(error.clone()));
                    return Err(error);
                }
            };
            self.serve(feed, cancel, surface, tracker, ready)
        })
    }
}

impl OverlayHost {
    fn observed_run(
        &self,
        cancel: &CancelToken,
        run: impl FnOnce() -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        let mut notification = StopNotification {
            observer: self.observer.as_deref(),
            completed: false,
        };
        let result = run();
        let result = if matches!(result, Err(BackendError::Cancelled)) && cancel.is_cancelled() {
            Ok(())
        } else {
            result
        };
        notification.completed = result.is_ok();
        result
    }

    fn serve(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        mut surface: Option<HostSurface>,
        tracker: HostTracker,
        ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
    ) -> Result<(), BackendError> {
        if let Some(observer) = &self.observer {
            observer.started();
        }
        ready(Ok(()));
        let result = self.run_host(feed, cancel, surface.as_mut(), &tracker);
        if let Some(surface) = &mut surface {
            surface.unmap();
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(portal) = &self.portal {
                portal.refresh_surface(None);
            }
            let mut tracker = tracker;
            tracker.stop();
        }
        result
    }
    fn observe_slices(&self, slices: &Slices, now: Instant) {
        if let Some(observer) = &self.observer {
            observer.slices(&slices.reward, &slices.kiosk, now);
        }
    }

    fn run_host(
        &self,
        feed: OverlayFeed,
        cancel: &CancelToken,
        mut surface: Option<&mut HostSurface>,
        tracker: &HostTracker,
    ) -> Result<(), BackendError> {
        let (wake, subscription) = subscribe_host(&surface, &feed);
        let initial_slices = feed.snapshot().slices;
        let mut automatic =
            AutomaticViews::new(wake, self.show_kiosk, initial_slices.setup.preferences);
        let mut coordinator = OverlayCoordinator::new();
        let mut state = State::default();
        let mut picker = relic_picker::Picker::default();
        let mut health_warnings = [false; 3];
        let mut measure = CosmicText::new();
        let mut previous: Option<DrawList> = None;
        let initial_window = tracker.current();
        #[cfg(windows)]
        let mut last_window_identity = platform_host::window_identity(initial_window.as_ref());
        #[cfg(target_os = "linux")]
        let mut last_x11_window = initial_window.clone();
        let mut riven = riven::RivenHost::new(self.riven.clone(), &initial_slices, initial_window);
        #[cfg(target_os = "linux")]
        let mut portal_generation = self.portal.as_ref().and_then(|portal| portal.generation());
        #[cfg(target_os = "linux")]
        riven.set_portal(self.portal.clone());
        while !cancel.is_cancelled() {
            let _ = subscription.changes();
            let slices = feed.snapshot().slices;
            #[cfg(windows)]
            let tracked = {
                let tracked = tracker.current();
                let identity = platform_host::window_identity(tracked.as_ref());
                if let Some(surface) = &mut surface {
                    surface.expect_window(identity);
                }
                if platform_host::window_replaced(&mut last_window_identity, identity) {
                    automatic.clear_window_views(&mut state);
                    coordinator.clear_frame_geometry();
                    riven.window_replaced(&mut state, &slices, &feed);
                }
                // Keep automatic session timing while unfocused; only the current tracker
                // snapshot can authorize mapping the surface or advancing a Riven visit.
                automatic.validate_window_evidence(&mut state, &slices, last_window_identity);
                tracked
            };
            #[cfg(target_os = "linux")]
            if let Some(portal) = &self.portal {
                portal.refresh_surface(surface.as_deref().and_then(HostSurface::as_wayland));
                let generation = portal.generation();
                if portal_generation != generation {
                    portal_generation = generation;
                    automatic.clear_window_views(&mut state);
                    coordinator.clear_frame_geometry();
                    riven.window_replaced(&mut state, &slices, &feed);
                }
                automatic.validate_portal_evidence(&mut state, &slices, portal);
            }
            #[cfg(target_os = "linux")]
            let tracked = tracker.current();
            #[cfg(target_os = "linux")]
            if matches!(tracker, HostTracker::X11(_))
                && platform_host::sync_x11_window(
                    &mut last_x11_window,
                    tracked.as_ref(),
                    surface.as_deref_mut(),
                    &mut automatic,
                    &mut state,
                    &slices,
                )
            {
                coordinator.clear_frame_geometry();
                riven.window_replaced(&mut state, &slices, &feed);
            }
            #[cfg(target_os = "linux")]
            if matches!(tracker, HostTracker::Sway(_)) {
                automatic.validate_sway_evidence(&mut state, &slices, tracked.as_ref());
            }
            let now = Instant::now();
            let preview = self.prepare_views(&slices, &mut state, &mut health_warnings, now);
            let evidence_changed =
                automatic.sync(&mut state, &slices, &mut coordinator, now, preview);
            riven.step(riven::RivenFrame {
                slices: &slices,
                state: &mut state,
                tracked: tracked.clone(),
                coordinator: &mut coordinator,
                feed: &feed,
                cancel,
                now,
            });
            reward::refresh_manual_evidence(&mut state, &slices, evidence_changed);
            state.step(now);
            picker.step(
                self,
                &slices,
                tracked.as_ref().filter(|_| surface.is_some()),
                cancel,
                now,
            );
            let Some(surface) = &mut surface else {
                std::thread::park_timeout(POLL);
                continue;
            };
            self.present_current(
                HostFrame {
                    surface,
                    coordinator: &mut coordinator,
                    state: &state,
                    reward_interface: automatic.reward_interface,
                    kiosk_valid: automatic.kiosk.valid,
                    picker: picker.panel.as_ref().filter(|_| state.manual.is_none()),
                    measure: &mut measure,
                    previous: &mut previous,
                    reward_session: slices.reward.session,
                },
                tracked,
                tracker,
                cancel,
            )?;
        }
        // Dropping the host joins a pending capture before shutdown is reported.
        drop(riven);
        drop(picker);
        Ok(())
    }

    fn prepare_views(
        &self,
        slices: &Slices,
        state: &mut State,
        health_warnings: &mut [bool; 3],
        now: Instant,
    ) -> bool {
        let preview = self.preview.swap(false, Ordering::AcqRel);
        if preview && slices.setup.preferences.relic_overlay {
            state.preview_reward();
        }
        self.observe_slices(slices, now);
        warn_health(slices, health_warnings);
        preview
    }

    fn present_current(
        &self,
        frame: HostFrame<'_>,
        tracked: Option<placement::TrackedWindow>,
        tracker: &HostTracker,
        cancel: &CancelToken,
    ) -> Result<(), BackendError> {
        let active = frame.state.reward_presence.is_visible()
            || frame.state.kiosk_motion.is_visible()
            || frame.state.riven.is_some()
            || frame.state.manual.is_some()
            || frame.picker.is_some();
        frame
            .coordinator
            .sync_from_current(tracked, frame.surface)
            .map_err(surface_failure)?;
        frame
            .coordinator
            .set_idle(!active, frame.surface)
            .map_err(surface_failure)?;
        self.dispatch_surface_events(
            frame.surface,
            frame.coordinator,
            frame.state,
            frame.previous,
        )?;
        if !frame.coordinator.is_mapped()
            && let Some(observer) = &self.observer
        {
            observer.relic_picker_presented(None);
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        #[cfg(windows)]
        let _ = tracker;
        #[cfg(target_os = "linux")]
        if !platform_host::frame_current(self, tracker, frame.coordinator, frame.surface)? {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        let frame = HostFrame {
            picker: frame.picker.filter(|panel| {
                self.portal
                    .as_ref()
                    .is_none_or(|portal| portal.matches(&panel.geometry))
            }),
            ..frame
        };
        self.render_frame(frame)
    }

    fn dispatch_surface_events(
        &self,
        surface: &mut HostSurface,
        coordinator: &mut OverlayCoordinator,
        state: &State,
        previous: &mut Option<DrawList>,
    ) -> Result<(), BackendError> {
        let events = surface.wait(POLL).map_err(surface_failure)?;
        if events.iter().any(|event| {
            matches!(
                event,
                overlay::SurfaceEvent::Configured(_)
                    | overlay::SurfaceEvent::Closed
                    | overlay::SurfaceEvent::OutputGone
            )
        }) {
            *previous = None;
        }
        #[cfg(target_os = "linux")]
        if let Some(at) = surface.take_watched_frame_callback()
            && let Some(observer) = &self.observer
        {
            observer.frame_callback(at);
        }
        coordinator.handle_surface_events(&events, surface);
        if !coordinator.is_mapped() {
            *previous = None;
        }
        if let Some(observer) = &self.observer {
            observer.riven_visibility(
                state.riven_view().is_some()
                    || matches!(state.manual, Some(ManualView::Preview(_))),
                coordinator.is_mapped(),
            );
            observer.visibility(
                state.reward_presence.is_visible(),
                state.kiosk_motion.is_visible(),
                coordinator.is_mapped(),
            );
        }
        Ok(())
    }

    fn render_frame(&self, frame: HostFrame<'_>) -> Result<(), BackendError> {
        let HostFrame {
            surface,
            coordinator,
            state,
            reward_interface,
            kiosk_valid,
            picker,
            measure,
            previous,
            reward_session,
        } = frame;
        if coordinator.is_ready()
            && let (Some(cfg), Some(tracked)) = (coordinator.config(), coordinator.tracked())
        {
            let mut list = DrawList::new(cfg.buffer_size());
            let mut has_reward = false;
            let mut has_kiosk = false;
            let mut has_riven = false;
            let mut picker_era = None;
            let placement_matches = platform_host::overlay_output_matches(self, cfg, tracked);
            if placement_matches
                && picker.is_none()
                && let Some(view) = &state.reward
                && state.manual.is_none()
                && let Some(interface) = reward_interface
                && state.reward_presence.is_visible()
            {
                let place = Placement::new(cfg.logical, cfg.scale, tracked.logical_rect)
                    .map_err(unavailable)?;
                let part = reward_scene(
                    cfg.buffer_size(),
                    &place.hud().with_interface(interface),
                    view,
                    state.reward_presence.opacity(),
                    measure,
                );
                has_reward = !part.is_blank();
                list.append(part);
            }
            if placement_matches
                && let Some(view) = &state.kiosk
                && state.manual.is_none()
                && state.kiosk_motion.is_visible()
                && kiosk_valid
                && !coordinator.needs_recapture()
                && let Ok(Some(place)) = coordinator.placement()
            {
                let part = kiosk_scene(
                    cfg.buffer_size(),
                    &place.hud(),
                    view,
                    state.kiosk_motion.frame(),
                    measure,
                );
                has_kiosk = !part.is_blank();
                list.append(part);
            }
            if placement_matches
                && let Some(view) = &state.riven
                && state.manual.is_none()
                && !coordinator.needs_recapture()
                && let Ok(Some(place)) = coordinator.placement()
            {
                let part = riven_scene(cfg.buffer_size(), &place.hud(), view, measure);
                has_riven = !part.is_blank();
                list.append(part);
            }
            if placement_matches
                && let Some(manual) = &state.manual
                && !coordinator.needs_recapture()
                && let Ok(Some(place)) = coordinator.placement()
            {
                has_riven = matches!(manual, ManualView::Riven(_) | ManualView::Preview(_));
                let part = manual::scene(cfg.buffer_size(), &place.hud(), manual, measure);
                list.append(part);
            }
            if placement_matches {
                picker_era = relic_picker::append_scene(cfg, picker, measure, &mut list);
            }
            let commits = surface.commits();
            if present_frame(
                surface,
                &list,
                previous.as_ref(),
                surface.buffer_count() > 0,
            )
            .map_err(surface_failure)?
            {
                coordinator.mark_presented();
                if surface.commits() > commits
                    && has_riven
                    && let Some(observer) = &self.observer
                {
                    let graded = state.riven_view().is_some_and(|view| {
                        view.old
                            .iter()
                            .chain(&view.new)
                            .any(|stat| stat.grade.is_some())
                    });
                    observer.riven_presented(graded);
                }
                if surface.commits() > commits
                    && let Some(observer) = &self.observer
                {
                    observer.relic_picker_presented(picker_era);
                    let watch =
                        observer.presented(has_reward, has_kiosk, reward_session, Instant::now());
                    #[cfg(target_os = "linux")]
                    if watch {
                        surface.watch_frame_callback(surface.commits());
                    }
                    #[cfg(windows)]
                    let _ = watch;
                }
                *previous = Some(list);
            }
        }
        Ok(())
    }
}

fn subscribe_host(
    surface: &Option<&mut HostSurface>,
    feed: &OverlayFeed,
) -> (Arc<dyn overlay::Wake>, runtime::Subscription) {
    let wake = surface.as_ref().map_or_else(
        || Arc::new(ThreadWake(std::thread::current())) as Arc<dyn overlay::Wake>,
        |surface| surface.waker(),
    );
    let subscription = feed.subscribe({
        let wake = Arc::clone(&wake);
        move || wake.wake()
    });
    (wake, subscription)
}

struct ThreadWake(std::thread::Thread);

impl overlay::Wake for ThreadWake {
    fn wake(&self) {
        self.0.unpark();
    }
}

fn warn_health(slices: &Slices, warnings: &mut [bool; 3]) {
    for (index, (name, health)) in [
        ("capture", slices.health.capture.state),
        ("reward recognition", slices.health.rewards.state),
        ("kiosk recognition", slices.health.kiosk.state),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(message) = health_transition(name, &mut warnings[index], health) {
            tracing::warn!("{message}");
        }
    }
}

struct HostFrame<'a> {
    surface: &'a mut HostSurface,
    coordinator: &'a mut OverlayCoordinator,
    state: &'a State,
    reward_interface: Option<recognize::Interface>,
    kiosk_valid: bool,
    picker: Option<&'a relic_picker::Panel>,
    measure: &'a mut CosmicText,
    previous: &'a mut Option<DrawList>,
    reward_session: Option<u64>,
}

fn present_frame(
    surface: &mut impl OverlaySurface,
    list: &DrawList,
    previous: Option<&DrawList>,
    has_buffer: bool,
) -> Result<bool, overlay::SurfaceError> {
    // A configure can reset `previous` while old pixels still need clearing.
    if !has_buffer && list.is_blank() {
        return Ok(false);
    }
    let damage = list.damage(previous);
    if damage == Damage::None {
        return Ok(false);
    }
    surface.present(list, damage)?;
    Ok(true)
}

fn reward_layout(interface: Option<&str>) -> Option<recognize::Interface> {
    match interface {
        Some("full") => Some(recognize::Interface::Full),
        Some("legacy") => Some(recognize::Interface::Legacy),
        _ => None,
    }
}

fn sync_reward(
    tx: &overlay::OverlaySender,
    slices: &Slices,
    prices: Option<&PriceTable>,
    rewards: Option<&[RewardCatalogEntry]>,
) -> Option<recognize::Interface> {
    let interface = reward_layout(slices.reward.interface.as_deref());
    if let Some(view) = reward_view(slices, prices, rewards) {
        let _ = tx.send(OverlayCommand::Show(OverlayContent::Reward(Arc::new(view))));
    } else if interface.is_none()
        || matches!(
            slices.reward.phase,
            RewardPhase::Idle | RewardPhase::Armed | RewardPhase::Unread
        )
    {
        let _ = tx.send(OverlayCommand::Hide {
            kind: ContentKind::Reward,
            reason: HideReason::SessionEnded,
        });
    }
    interface
}

fn health_transition(name: &str, warned: &mut bool, state: HealthState) -> Option<String> {
    let failed = matches!(state, HealthState::Failed | HealthState::Degraded);
    if failed == *warned {
        return None;
    }
    *warned = failed;
    Some(if failed {
        format!("{name} is unavailable or degraded; overlay output may be missing")
    } else {
        format!("{name} recovered")
    })
}

fn price(table: Option<&PriceTable>, name: &str) -> Option<u32> {
    table.and_then(|t| t.price_for(name))
}
fn reward_view(
    slices: &Slices,
    table: Option<&PriceTable>,
    rewards: Option<&[RewardCatalogEntry]>,
) -> Option<RewardView> {
    let slice = &slices.reward;
    if slice.phase != RewardPhase::Resolved || reward_layout(slice.interface.as_deref()).is_none() {
        return None;
    }
    let session = slice.session?;
    let count = slice
        .expected_cards
        .unwrap_or(slice.cards.len())
        .clamp(1, 4) as u8;
    let cards = slice
        .cards
        .iter()
        .take(count as usize)
        .map(|c| RewardCardView {
            name: c.name.clone(),
            platinum: price(table, &c.name),
            ducats: reward_ducats(rewards, &c.name),
            owned: 0,
            ownership_verified: false,
            confidence: c.confidence,
            mastery: None,
        })
        .collect();
    let mut view = RewardView {
        session,
        cards_on_screen: count,
        cards,
        best_platinum: None,
        best_ducats: None,
        ownership_verified: false,
    };
    populate_reward_evidence(&mut view, slices);
    let complete = slice.expected_cards == Some(slice.cards.len())
        && slice.expected_cards == Some(view.cards.len())
        && slice.expected_cards == Some(usize::from(view.cards_on_screen));
    crown_rewards(&mut view, complete);
    Some(view)
}
fn kiosk_view(slice: &KioskSlice, table: Option<&PriceTable>) -> Option<KioskView> {
    if slice.interface.as_deref() != Some("full") {
        return None;
    }
    let session = slice.session?;
    let cells = slice
        .cells
        .iter()
        .filter_map(|c| {
            let platinum = price(table, &c.name);
            Some(KioskCell {
                col: u8::try_from(c.col).ok()?,
                row: u8::try_from(c.row).ok()?,
                name: c.name.clone(),
                platinum,
                mastery: None,
            })
            .filter(|c| c.platinum.is_some())
        })
        .collect();
    let basket: Vec<_> = slice
        .basket
        .iter()
        .filter_map(|r| {
            Some(BasketChip {
                index: u8::try_from(r.index).ok()?,
                name: r.name.clone(),
                platinum: price(table, &r.name).map(|p| p.saturating_mul(r.quantity)),
            })
        })
        .collect();
    let total_platinum = basket.iter().try_fold(0u32, |total, c| {
        c.platinum.map(|price| total.saturating_add(price))
    });
    Some(KioskView {
        session,
        epoch: slice.scroll.look,
        cells,
        basket,
        total_platinum,
        scroll_dy: slice.scroll_dy.unwrap_or(0) as f32,
        mastery: KioskMasteryStatus::Off,
    })
}

enum ManualView {
    Reward(RewardView, recognize::Interface),
    Kiosk(KioskView),
    Riven(RivenView),
    Preview(crate::riven_chat_preview::Preview),
}

#[derive(Default)]
struct State {
    riven: Option<RivenView>,
    manual: Option<ManualView>,
    reward: Option<Arc<RewardView>>,
    kiosk: Option<Arc<KioskView>>,
    reward_presence: Presence,
    kiosk_motion: KioskMotion,
    deadline: Option<Instant>,
    expired_session: Option<u64>,
    superseded_reward: Option<u64>,
    superseded_kiosk: Option<u64>,
    unverified_window_sessions: (Option<u64>, Option<u64>),
    restore_reward: bool,
    restore_kiosk: bool,
}
impl State {
    fn riven_view(&self) -> Option<&RivenView> {
        match &self.manual {
            Some(ManualView::Riven(view)) => Some(view),
            Some(_) => None,
            None => self.riven.as_ref(),
        }
    }
    fn withdraw_disabled_reward(&mut self, enabled: bool) {
        if !enabled {
            if let Some(view) = &self.reward {
                self.expired_session = Some(view.session);
            }
            self.reward = None;
            self.reward_presence = Presence::default();
            self.deadline = None;
        }
    }
    fn preview_reward(&mut self) {
        self.expired_session = None;
    }
    fn invalidate_kiosk(&mut self) {
        self.kiosk = None;
        self.kiosk_motion.reset();
    }
    fn apply(&mut self, cmd: OverlayCommand, now: Instant) {
        match cmd {
            OverlayCommand::Show(OverlayContent::Reward(view))
                if self.expired_session != Some(view.session)
                    && !self.reward_superseded(Some(view.session)) =>
            {
                if self.reward.as_ref().map(|v| v.session) != Some(view.session)
                    || !self.reward_presence.is_shown()
                {
                    self.reward_presence.restart(now);
                    self.deadline = Some(now + REWARD_TIMEOUT);
                } else {
                    self.reward_presence.show(now);
                }
                self.reward = Some(view);
            }
            OverlayCommand::Show(OverlayContent::Kiosk(view))
                if !self.kiosk_superseded(Some(view.session)) =>
            {
                self.kiosk_motion.show(&view, now);
                self.kiosk = Some(view);
            }
            OverlayCommand::Hide {
                kind: ContentKind::Reward,
                ..
            } => {
                self.reward_presence.hide(now);
                self.deadline = None;
            }
            OverlayCommand::Hide {
                kind: ContentKind::Kiosk,
                ..
            } => self.kiosk_motion.hide(now),
            _ => {}
        }
    }
    fn step(&mut self, now: Instant) {
        if self.deadline.is_some_and(|end| now >= end) {
            self.expired_session = self.reward.as_ref().map(|v| v.session);
            self.deadline = None;
            self.reward_presence.hide(now);
        }
        self.reward_presence.step(now);
        self.kiosk_motion.step(now);
    }
}

#[cfg(feature = "live-checks")]
#[path = "overlay_host_observer.rs"]
mod app_observer;
#[cfg(feature = "live-checks")]
pub use app_observer::{AppEvidence, AppHostStatus, AppObserver, Evidence};

#[cfg(all(test, target_os = "linux"))]
#[path = "../../overlay-wayland/tests/support/mod.rs"]
mod compositor;

#[cfg(test)]
mod tests {
    use super::*;
    use capture::{
        BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, SourceKind, Transform,
    };
    use runtime::kiosk_poller::{ChipRect, KioskBasketRow};

    #[test]
    fn terminal_notification_reports_normal_exit_and_panic() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct Recorder(Mutex<Vec<HostExit>>);
        impl Observer for Recorder {
            fn stopped(&self, exit: HostExit) {
                self.0.lock().unwrap().push(exit);
            }
        }

        let recorder = Recorder::default();
        drop(StopNotification {
            observer: Some(&recorder),
            completed: true,
        });
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _notification = StopNotification {
                observer: Some(&recorder),
                completed: false,
            };
            panic!("synthetic host panic");
        }));
        assert_eq!(
            *recorder.0.lock().unwrap(),
            [HostExit::Completed, HostExit::Failed]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancellation_during_stalled_active_map_is_a_normal_host_exit() {
        use std::sync::Mutex;
        #[derive(Default)]
        struct Recorder(Mutex<Option<HostExit>>);
        impl Observer for Recorder {
            fn stopped(&self, exit: HostExit) {
                *self.0.lock().unwrap() = Some(exit);
            }
        }
        let compositor = compositor::start(Default::default());
        let cancel = CancelToken::new();
        let signal = cancel.clone();
        let token = cancel.clone();
        let mut surface = overlay_wayland::LayerShellSurface::from_connection_cancellable(
            compositor.connection(),
            move || token.is_cancelled(),
        )
        .unwrap();
        compositor.pause();
        let observer = Arc::new(Recorder::default());
        let host = OverlayHost::new(Some(observer.clone()));
        let interrupter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            signal.cancel();
        });
        let result = host.observed_run(&cancel, || {
            surface.map(&compositor::dp1()).map_err(surface_failure)
        });
        interrupter.join().unwrap();
        assert!(result.is_ok());
        assert_eq!(*observer.0.lock().unwrap(), Some(HostExit::Completed));
    }

    pub(super) fn geometry(x: i32, width: u32) -> FrameGeometry {
        FrameGeometry::new(
            BufferSize::new(width, 900),
            LogicalRect::new(x, 0, width, 900),
            OutputInfo {
                name: "test".into(),
                logical_rect: LogicalRect::new(0, 0, 3000, 1000),
                scale: Scale120::ONE,
            },
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }
    pub(super) fn kiosk() -> KioskSlice {
        KioskSlice {
            session: Some(1),
            state: KioskState::Open,
            geometry: Some(geometry(0, 1600)),
            settled_geometry: Some(geometry(0, 1600)),
            read_latency: Some(Duration::from_millis(42)),
            settled_look: Some(0),
            scroll: runtime::kiosk_poller::KioskScroll {
                look: 0,
                dy: Some(0),
            },
            settled_session: Some(1),
            interface: Some("full".into()),
            scroll_dy: Some(0),
            ..Default::default()
        }
    }
    #[test]
    fn reward_projection_joins_catalogue_and_preserves_platinum_and_absence() {
        use runtime::reward_session::{CardSource, RewardCard};
        use warframe_acquisition::CatalogIndex;

        // Values and component shapes from the catalogue fixtures in catalog_index.rs.
        let catalog = CatalogIndex::from_wfcd_json(br#"[
              {"uniqueName":"/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow","name":"Paris Prime","type":"Bow","category":"Primary","masterable":true,
               "components":[{"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString","name":"String","tradable":true,"ducats":15,"primeSellingPrice":15}]},
              {"uniqueName":"/Lotus/Powersuits/Lavos/LavosPrime","name":"Lavos Prime","type":"Warframe","category":"Warframes","masterable":true,
               "components":[{"uniqueName":"/Lotus/Types/Recipes/Warframes/LavosPrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15,"primeSellingPrice":15}]},
              {"uniqueName":"/Lotus/Types/Recipes/FormaBlueprint","name":"Forma Blueprint","type":"Misc","category":"Misc","ducats":0}
            ]"#).unwrap();
        let mut entries = catalog.reward_entries();
        // Exercise the component spelling even when the index also synthesizes a recipe name.
        entries.retain(|entry| entry.name != "Lavos Prime Chassis Blueprint");
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "Lavos Prime Chassis")
        );
        let prices = PriceTable::from_dump_json(
            br#"{
              "Paris Prime String":[{"order_type":"sell","median":20.0,"volume":10}]
            }"#,
            "2026-07-27",
        )
        .unwrap();
        let slices = Slices {
            reward: Arc::new(RewardSlice {
                session: Some(1),
                phase: RewardPhase::Resolved,
                interface: Some("full".into()),
                cards: [
                    "Paris Prime String",
                    "Lavos Prime Chassis Blueprint",
                    "Forma Blueprint",
                ]
                .into_iter()
                .map(|name| RewardCard {
                    name: name.into(),
                    source: CardSource::Ocr,
                    confidence: 1.0,
                    is_local: false,
                })
                .collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let view = reward_view(&slices, Some(&prices), Some(&entries)).unwrap();
        assert_eq!(
            view.cards
                .iter()
                .map(|card| card.ducats)
                .collect::<Vec<_>>(),
            vec![Some(15), Some(15), None]
        );
        assert_eq!(view.cards[0].platinum, Some(20));
        let unavailable = reward_view(&slices, Some(&prices), None).unwrap();
        assert!(unavailable.cards.iter().all(|card| card.ducats.is_none()));
        assert_eq!(unavailable.cards[0].platinum, Some(20));
    }

    #[test]
    fn reward_projection_prefers_exact_names_and_rejects_ambiguous_aliases() {
        use runtime::reward_session::{CardSource, RewardCard};
        let slices = Slices {
            reward: Arc::new(RewardSlice {
                session: Some(1),
                phase: RewardPhase::Resolved,
                interface: Some("full".into()),
                cards: ["2X Example Blueprint", "Example Blueprint"]
                    .into_iter()
                    .map(|name| RewardCard {
                        name: name.into(),
                        source: CardSource::Ocr,
                        confidence: 1.0,
                        is_local: false,
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let entries = vec![
            RewardCatalogEntry {
                name: "Example".into(),
                ducats: 15,
            },
            RewardCatalogEntry {
                name: "Example Blueprint".into(),
                ducats: 45,
            },
        ];
        let view = reward_view(&slices, None, Some(&entries)).unwrap();
        assert_eq!(view.cards[0].ducats, None);
        assert_eq!(view.cards[1].ducats, Some(45));
        let view = reward_view(&slices, None, Some(&entries[1..])).unwrap();
        assert_eq!(view.cards[0].ducats, Some(45));
    }

    #[test]
    fn fresh_blank_does_not_consume_the_first_frame_permission() {
        use overlay::{DrawOp, FakeSurface, PxRect, Rgba8, SurfaceEvent, SurfaceTarget};

        let mut surface = FakeSurface::new("test", Scale120::ONE);
        surface
            .map(&SurfaceTarget {
                output: "test".into(),
                logical: LogicalRect::new(0, 0, 1600, 900),
            })
            .unwrap();
        assert!(matches!(
            surface.wait(Duration::ZERO).unwrap().as_slice(),
            [SurfaceEvent::Configured(_)]
        ));
        let mut blank = DrawList::new(BufferSize::new(1600, 900));
        blank.layer(None, 0.0, |list| {
            list.push(DrawOp::Rect {
                rect: PxRect::new(10.0, 10.0, 50.0, 30.0),
                radius: 0.0,
                fill: Some(Rgba8::WHITE),
                stroke: None,
            })
        });
        assert!(blank.is_blank());
        assert!(!present_frame(&mut surface, &blank, None, false).unwrap());
        assert!(surface.presented().is_empty());

        let mut visible = DrawList::new(blank.size());
        visible.push(DrawOp::Rect {
            rect: PxRect::new(10.0, 10.0, 50.0, 30.0),
            radius: 0.0,
            fill: Some(Rgba8::WHITE),
            stroke: None,
        });
        // No FrameReady has been delivered between these submission attempts.
        assert!(present_frame(&mut surface, &visible, None, false).unwrap());
        assert_eq!(surface.presented().len(), 1);
        assert_eq!(surface.presented()[0].1, Damage::Full);
        assert_eq!(
            present_frame(&mut surface, &blank, Some(&visible), true),
            Err(overlay::SurfaceError::NotReady)
        );
        assert_eq!(
            surface.wait(Duration::ZERO).unwrap(),
            vec![SurfaceEvent::FrameReady]
        );
        assert!(present_frame(&mut surface, &blank, Some(&visible), true).unwrap());
        assert_ne!(surface.presented()[1].1, Damage::None);
        surface.wait(Duration::ZERO).unwrap();
        assert!(present_frame(&mut surface, &visible, Some(&blank), true).unwrap());
        surface.wait(Duration::ZERO).unwrap();
        // A configure discards the previous list but the old buffer still needs clearing.
        assert!(present_frame(&mut surface, &blank, None, true).unwrap());
        assert_eq!(surface.presented()[3].1, Damage::Full);
        assert!(surface.presented()[3].0.is_blank());
    }
    #[test]
    fn a_move_reuses_data_but_resize_waits_for_a_fresh_read() {
        let old = kiosk();
        let mut moved = old.clone();
        moved.geometry = Some(geometry(100, 1600));
        assert!(!viewport_changed(&old, &moved));
        let mut resized = moved.clone();
        resized.geometry = Some(geometry(100, 1200));
        assert!(viewport_changed(&moved, &resized));
        assert!(!settled_read_changed(&moved, &resized));
        let mut read = resized.clone();
        read.read_latency = Some(Duration::from_millis(43));
        assert!(settled_read_changed(&resized, &read));
        read.interface = Some("legacy".into());
        assert!(viewport_changed(&resized, &read));
    }
    #[test]
    fn preview_restarts_a_timed_out_current_reward() {
        let now = Instant::now();
        let view = Arc::new(RewardView {
            session: 99,
            cards_on_screen: 1,
            cards: vec![],
            best_platinum: None,
            best_ducats: None,
            ownership_verified: false,
        });
        let mut state = State::default();
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(view.clone())),
            now,
        );
        state.step(now + REWARD_TIMEOUT);
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(view.clone())),
            now + REWARD_TIMEOUT,
        );
        assert!(!state.reward_presence.is_shown());
        state.preview_reward();
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(view)),
            now + REWARD_TIMEOUT,
        );
        assert!(state.reward_presence.is_shown());
    }
    #[cfg(feature = "live-checks")]
    #[test]
    fn worker_spawn_failure_is_nonblocking_and_latched() {
        let observer = Arc::new(AppObserver::default());
        let host = OverlayHost::new(Some(observer.clone()));
        let guard = observer.0.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            OverlayBackend::startup_failed(&host);
            tx.send(()).unwrap();
        });
        let completed = rx.recv_timeout(Duration::from_secs(30)).is_ok();
        drop(guard);
        thread.join().unwrap();
        assert!(
            completed,
            "startup notification must not wait for the observer lock"
        );
        observer.started();
        assert_eq!(observer.evidence().host, AppHostStatus::Failed);
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn app_host_failure_is_latched_across_a_later_restart() {
        let observer = Arc::new(AppObserver::default());
        let host = OverlayHost::new(Some(observer.clone()));
        let cancel = CancelToken::new();
        assert!(
            host.observed_run(&cancel, || Err(unavailable("synthetic startup failure")))
                .is_err()
        );
        assert_eq!(observer.evidence().host, AppHostStatus::Failed);
        observer.started();
        observer.presented(true, true, None, Instant::now());
        observer.stopped(HostExit::Completed);
        assert_eq!(observer.evidence().host, AppHostStatus::Failed);
    }
    #[cfg(feature = "live-checks")]
    #[test]
    fn app_evidence_requires_a_presentation_before_withdrawal() {
        let observer = AppObserver::default();
        observer.slices(
            &RewardSlice::default(),
            &KioskSlice::default(),
            Instant::now(),
        );
        observer.visibility(false, false, false);
        assert_eq!(observer.evidence(), AppEvidence::default());
        observer.visibility(true, true, true);
        observer.presented(true, true, None, Instant::now());
        observer.presented(false, false, None, Instant::now());
        assert_eq!(observer.evidence().reward_dismissed, Evidence::Unverified);
        assert_eq!(observer.evidence().kiosk_dismissed, Evidence::Unverified);
        let open = KioskSlice {
            state: KioskState::Open,
            ..Default::default()
        };
        observer.slices(&RewardSlice::default(), &open, Instant::now());
        observer.visibility(false, false, true);
        observer.presented(false, false, None, Instant::now());
        assert_eq!(observer.evidence().reward_dismissed, Evidence::Observed);
        assert_eq!(observer.evidence().kiosk_dismissed, Evidence::Unverified);
        let closing = KioskSlice {
            state: KioskState::Closing,
            ..Default::default()
        };
        observer.slices(&RewardSlice::default(), &closing, Instant::now());
        observer.visibility(false, false, false);
        assert_eq!(observer.evidence().kiosk_dismissed, Evidence::Observed);
    }
    #[test]
    fn reward_timeout_does_not_reshow_the_same_session() {
        let now = Instant::now();
        let view = Arc::new(RewardView {
            session: 7,
            cards_on_screen: 1,
            cards: vec![],
            best_platinum: None,
            best_ducats: None,
            ownership_verified: false,
        });
        let mut state = State::default();
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(view.clone())),
            now,
        );
        state.step(now + REWARD_TIMEOUT);
        assert!(!state.reward_presence.is_shown());
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(view)),
            now + REWARD_TIMEOUT,
        );
        assert!(!state.reward_presence.is_shown());
        let next = Arc::new(RewardView {
            session: 8,
            cards_on_screen: 1,
            cards: vec![],
            best_platinum: None,
            best_ducats: None,
            ownership_verified: false,
        });
        state.apply(
            OverlayCommand::Show(OverlayContent::Reward(next)),
            now + REWARD_TIMEOUT,
        );
        assert!(state.reward_presence.is_shown());
    }
    #[test]
    fn basket_unknown_prices_are_still_shown() {
        let mut slice = kiosk();
        slice.basket.push(KioskBasketRow {
            index: 0,
            name: "part".into(),
            quantity: 2,
            score: 1.0,
            rect: ChipRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
        });
        let view = kiosk_view(&slice, None).unwrap();
        assert_eq!(view.basket.len(), 1);
        assert_eq!(view.basket[0].platinum, None);
        assert_eq!(view.total_platinum, None);
    }
    #[test]
    fn health_warnings_are_sanitized_deduplicated_and_recover() {
        let mut warned = false;
        assert!(
            health_transition("capture", &mut warned, HealthState::Failed)
                .unwrap()
                .contains("capture")
        );
        assert!(health_transition("capture", &mut warned, HealthState::Degraded).is_none());
        assert!(
            health_transition("capture", &mut warned, HealthState::Ready)
                .unwrap()
                .contains("recovered")
        );
    }
    #[test]
    fn total_is_unknown_if_any_basket_row_is_unpriced() {
        let table: PriceTable = serde_json::from_value(
            serde_json::json!({"prices": {"known": 10}, "dump_date": "2026-11-18"}),
        )
        .unwrap();
        let mut slice = kiosk();
        for (index, name) in ["known", "unknown"].into_iter().enumerate() {
            slice.basket.push(KioskBasketRow {
                index: index as u32,
                name: name.into(),
                quantity: 2,
                score: 1.0,
                rect: ChipRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
            });
        }
        let mixed = kiosk_view(&slice, Some(&table)).unwrap();
        assert_eq!(mixed.basket[0].platinum, Some(20));
        assert_eq!(mixed.total_platinum, None);
        slice.basket.pop();
        assert_eq!(
            kiosk_view(&slice, Some(&table)).unwrap().total_platinum,
            Some(20)
        );
    }
    #[test]
    fn kiosk_stays_visible_until_explicit_close() {
        let now = Instant::now();
        let view = Arc::new(kiosk_view(&kiosk(), None).unwrap());
        let mut state = State::default();
        state.apply(OverlayCommand::Show(OverlayContent::Kiosk(view)), now);
        state.step(now + Duration::from_secs(3));
        assert!(state.kiosk_motion.is_visible());
        state.apply(
            OverlayCommand::Hide {
                kind: ContentKind::Kiosk,
                reason: HideReason::SessionEnded,
            },
            now + Duration::from_secs(3),
        );
        state.step(now + Duration::from_secs(4));
        assert!(!state.kiosk_motion.is_visible());
    }
}

#[cfg(test)]
#[path = "overlay_host_kiosk_tests.rs"]
mod kiosk_tests;

#[cfg(all(test, target_os = "linux", feature = "live-checks"))]
#[path = "overlay_host_riven_fixture.rs"]
mod riven_fixture;

#[cfg(all(test, target_os = "linux", feature = "live-checks"))]
mod entry_fixture {
    use super::*;
    use capture_wayland::HyprlandIpc;
    use placement::{GameMatch, TrackTarget, TrackerOptions};
    use runtime::access::{AccessMode, PersistedSetup, Preferences};
    use runtime::fake::FakeBackend;
    use runtime::reward_session::{
        Read, ReadCard, ReadError, ReadRequest, RewardBackend, RewardReader, Timing,
    };
    use runtime::{LogStamp, Observation, OverlayIntent, RewardEvent, Runtime};
    use std::sync::Mutex;
    use warframe_acquisition::{PriceTable, RelicRewardIndex};
    use wayland_test_support::ipc::FakeHyprland;

    const RELIC: &str = "/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze";
    pub(super) const NOW: u64 = 1_800_000_000;

    struct Reader;
    impl RewardReader for Reader {
        fn read(&mut self, _: &ReadRequest<'_>) -> Result<Read, ReadError> {
            Ok(Read {
                cards: vec![
                    ReadCard {
                        name: "Paris Prime String".into(),
                        confidence: 0.95,
                    },
                    ReadCard {
                        name: "Braton Prime Blueprint".into(),
                        confidence: 0.95,
                    },
                ],
                interface: "full".into(),
                win32_window: None,
                window_geometry: None,
                capture: Duration::from_millis(1),
                ocr: Duration::from_millis(1),
            })
        }
        fn release(&mut self) {}
    }
    struct Rewards;
    impl RewardBackend for Rewards {
        fn open(&self) -> Result<Box<dyn RewardReader>, ReadError> {
            Ok(Box::new(Reader))
        }
        fn timing(&self) -> Timing {
            Timing {
                interval: Duration::from_millis(5),
                deadline: Duration::from_secs(2),
            }
        }
    }

    #[derive(Debug)]
    struct Kiosk;
    impl runtime::kiosk_poller::KioskPoll for Kiosk {
        fn look(
            &mut self,
            cancel: &runtime::kiosk_poller::KioskCancel<'_>,
        ) -> Result<runtime::kiosk_poller::LookReport, runtime::kiosk_poller::LookFailure> {
            use runtime::kiosk_poller::{ChipRect, KioskCell, KioskRead, LookFailure, LookReport};
            std::thread::sleep(Duration::from_millis(20));
            if cancel.is_cancelled() {
                return Err(LookFailure::new("cancelled"));
            }
            let geometry = capture::FrameGeometry::new(
                capture::BufferSize::new(160, 90),
                capture::LogicalRect::new(0, 0, 160, 90),
                capture::OutputInfo {
                    name: "DP-1".into(),
                    logical_rect: capture::LogicalRect::new(0, 0, 160, 90),
                    scale: capture::Scale120::ONE,
                },
                capture::Scale120::ONE,
                capture::Transform::Normal,
                capture::SourceKind::Window,
            )
            .unwrap();
            Ok(LookReport {
                geometry: Some(geometry),
                scroll: Some(0),
                revalidated: false,
                read: Some(KioskRead {
                    cells: vec![KioskCell {
                        col: 0,
                        row: 0,
                        name: "Paris Prime String".into(),
                        score: 0.95,
                        rect: ChipRect {
                            x: 0,
                            y: 0,
                            width: 10,
                            height: 10,
                        },
                    }],
                    basket: Vec::new(),
                    scroll_dy: 0,
                }),
                grid_absent: false,
                latency: Duration::from_millis(20),
                engine: "fake".into(),
                interface: "full".into(),
            })
        }
        fn reset(&mut self) {}
    }
    pub(super) struct KioskBackend;
    impl runtime::kiosk_poller::KioskBackend for KioskBackend {
        fn start(
            &self,
        ) -> Result<Box<dyn runtime::kiosk_poller::KioskPoll>, runtime::kiosk_poller::StartError>
        {
            Ok(Box::new(Kiosk))
        }
        fn close_grace(&self) -> Duration {
            Duration::from_millis(150)
        }
    }

    pub(super) struct PrivateHost {
        pub(super) host: OverlayHost,
        pub(super) connection: Mutex<Option<wayland_client::Connection>>,
        pub(super) ipc: HyprlandIpc,
    }
    impl OverlayBackend for PrivateHost {
        fn run(
            &self,
            feed: OverlayFeed,
            cancel: &CancelToken,
            ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
        ) -> Result<(), BackendError> {
            self.host.observed_run(cancel, || {
                let conn = self.connection.lock().unwrap().take().unwrap();
                let token = cancel.clone();
                let surface = overlay_wayland::LayerShellSurface::from_connection_cancellable(
                    conn,
                    move || token.is_cancelled(),
                )
                .map_err(surface_failure)?;
                let tracker = placement::HyprlandTracker::start(
                    self.ipc.clone(),
                    TrackTarget::Criteria(GameMatch::default()),
                    TrackerOptions::default(),
                    Some(surface.waker()),
                )
                .map_err(unavailable)?;
                self.host.serve(
                    feed,
                    cancel,
                    Some(HostSurface::wayland(surface)),
                    HostTracker::Hyprland(tracker),
                    ready,
                )
            })
        }
    }
    pub(super) fn until(what: &str, f: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[derive(Default)]
    struct WatchVisibility {
        inner: AppObserver,
        reward: AtomicBool,
        kiosk: AtomicBool,
    }
    impl Observer for WatchVisibility {
        fn started(&self) {
            self.inner.started();
        }
        fn slices(&self, reward: &RewardSlice, kiosk: &KioskSlice, now: Instant) {
            self.inner.slices(reward, kiosk, now);
        }
        fn presented(&self, reward: bool, kiosk: bool, session: Option<u64>, now: Instant) -> bool {
            self.inner.presented(reward, kiosk, session, now)
        }
        fn visibility(&self, reward: bool, kiosk: bool, mapped: bool) {
            self.reward.store(reward, Ordering::Release);
            self.kiosk.store(kiosk, Ordering::Release);
            self.inner.visibility(reward, kiosk, mapped);
        }
        fn stopped(&self, exit: HostExit) {
            self.inner.stopped(exit);
        }
    }

    fn exercise(auto_start: bool, reward_only: bool) {
        let compositor = super::compositor::start(super::compositor::Config {
            auto_frames: true,
            ..Default::default()
        });
        let hypr = FakeHyprland::start([
            ("j/clients", r#"[{"address":"0x1","class":"warframe.x64.exe","title":"Warframe","mapped":true,"monitor":0,"workspace":{"id":1},"at":[0,0],"size":[160,90]}]"#.into()),
            ("j/monitors", r#"[{"id":0,"name":"DP-1","width":160,"height":90,"scale":1,"activeWorkspace":{"id":1}}]"#.into()),
        ]);
        let evidence = Arc::new(WatchVisibility::default());
        let host = OverlayHost::new(Some(evidence.clone()));
        let host = if reward_only {
            host.reward_only()
        } else {
            host
        };
        let host = Arc::new(PrivateHost {
            host,
            connection: Mutex::new(Some(compositor.connection())),
            ipc: hypr.ipc(),
        });
        let relics = RelicRewardIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionLithA1Bronze","rewards":[{"item":{"name":"Paris Prime String"}},{"item":{"name":"Braton Prime Blueprint"}}]}]"#).unwrap();
        let prices = PriceTable::from_dump_json(
            br#"{"Paris Prime String":[{"order_type":"sell","median":20.0,"volume":10}]}"#,
            "2026-07-27",
        )
        .unwrap();
        let fake = Arc::new(
            FakeBackend::new()
                .with_setup(PersistedSetup {
                    mode: AccessMode::Overlay,
                    preferences: Preferences::default(),
                })
                .with_clock(NOW)
                .with_cached_relic_catalog(relics, NOW)
                .with_cached_prices(prices),
        );
        let mut backends = fake.backends();
        backends.reward_session = Arc::new(Rewards);
        backends.kiosk_poller = Arc::new(KioskBackend);
        let runtime = Runtime::start_with_overlay(backends, Some(host), auto_start).unwrap();
        if !auto_start {
            runtime.dispatch(OverlayIntent::Start);
        }
        until("monitor", || !fake.monitor_sinks().is_empty());
        until("relic catalogue", || {
            runtime.snapshot().slices.collection.relic_catalog.is_some()
        });
        let sink = fake.monitor_sinks().pop().unwrap();
        assert!(sink.send(Observation::RewardScreen {
            event: RewardEvent::RelicsLoaded {
                relic_paths: vec![RELIC.into()]
            },
            at: LogStamp::default()
        }));
        assert!(sink.send(Observation::RewardScreen {
            event: RewardEvent::Choices {
                expected_choices: 2,
                local_reward_path: None
            },
            at: LogStamp::default()
        }));
        until("reward frame", || {
            evidence.inner.evidence().reward_presented == Evidence::Observed
        });
        until("reward buffer commit", || {
            !compositor.log.buffer_commits().is_empty()
        });
        if auto_start && !reward_only {
            runtime.dispatch(runtime::access::AccessIntent::SetRelicOverlay(false));
            until("relic overlay disabled", || {
                !runtime.snapshot().slices.setup.preferences.relic_overlay
            });
            until("reward hidden on disable", || {
                !evidence.reward.load(Ordering::Acquire)
            });
            assert!(runtime.snapshot().slices.setup.preferences.kiosk_overlay);
            runtime.dispatch(runtime::access::AccessIntent::SetRelicOverlay(true));
            until("relic overlay re-enabled", || {
                runtime.snapshot().slices.setup.preferences.relic_overlay
            });
            std::thread::sleep(Duration::from_millis(100));
            assert!(
                !evidence.reward.load(Ordering::Acquire),
                "old reward session must not reappear"
            );
        }
        assert!(sink.send(Observation::RewardScreen {
            event: RewardEvent::Closed,
            at: LogStamp::default()
        }));
        until("reward withdrawal", || {
            evidence.inner.evidence().reward_dismissed == Evidence::Observed
        });
        assert!(sink.send(Observation::Kiosk {
            event: runtime::KioskEvent::Opened,
            at: LogStamp::default()
        }));
        if reward_only {
            until("kiosk read", || {
                !runtime.snapshot().slices.kiosk.cells.is_empty()
            });
            std::thread::sleep(Duration::from_millis(150));
            assert_eq!(
                evidence.inner.evidence().kiosk_presented,
                Evidence::Unverified
            );
        } else {
            until("kiosk frame", || {
                evidence.inner.evidence().kiosk_presented == Evidence::Observed
            });
            if auto_start {
                runtime.dispatch(runtime::access::AccessIntent::SetKioskOverlay(false));
                until("kiosk overlay disabled", || {
                    !runtime.snapshot().slices.setup.preferences.kiosk_overlay
                });
                until("kiosk hidden on disable", || {
                    !evidence.kiosk.load(Ordering::Acquire)
                });
                assert!(runtime.snapshot().slices.setup.preferences.relic_overlay);
                let settled = runtime.snapshot().slices.kiosk.clone();
                std::thread::sleep(Duration::from_millis(150));
                assert_eq!(*runtime.snapshot().slices.kiosk, *settled);
                runtime.dispatch(runtime::access::AccessIntent::SetKioskOverlay(true));
                until("kiosk overlay re-enabled", || {
                    runtime.snapshot().slices.setup.preferences.kiosk_overlay
                });
                until("unchanged validated kiosk returns", || {
                    evidence.kiosk.load(Ordering::Acquire)
                });
                assert_eq!(*runtime.snapshot().slices.kiosk, *settled);
            }
        }
        assert!(sink.send(Observation::Kiosk {
            event: runtime::KioskEvent::Closed,
            at: LogStamp::default()
        }));
        if !reward_only {
            until("kiosk withdrawal", || {
                evidence.inner.evidence().kiosk_dismissed == Evidence::Observed
            });
        }
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }
    #[test]
    fn app_auto_start_presents_and_withdraws_on_private_compositor() {
        exercise(true, false);
    }
    #[test]
    fn cli_explicit_start_presents_and_withdraws_on_private_compositor() {
        exercise(false, false);
    }
    #[test]
    fn reward_only_host_does_not_present_kiosk() {
        exercise(false, true);
    }

    fn host_terminal_result(compositor_fails: bool) {
        #[derive(Default)]
        struct Recorder(Mutex<Option<HostExit>>);
        impl Observer for Recorder {
            fn stopped(&self, exit: HostExit) {
                *self.0.lock().unwrap() = Some(exit);
            }
        }

        let compositor = super::compositor::start(Default::default());
        let hypr = FakeHyprland::start([("j/clients", "[]".into()), ("j/monitors", "[]".into())]);
        let observer = Arc::new(Recorder::default());
        let host = Arc::new(PrivateHost {
            host: OverlayHost::new(Some(observer.clone())),
            connection: Mutex::new(Some(compositor.connection())),
            ipc: hypr.ipc(),
        });
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Overlay,
            preferences: Preferences::default(),
        }));
        let runtime = Runtime::start_with_overlay(fake.backends(), Some(host), true).unwrap();
        until("host startup", || !hypr.requests().is_empty());
        if compositor_fails {
            drop(compositor);
            until("failure notification", || {
                observer.0.lock().unwrap().is_some()
            });
            assert_eq!(*observer.0.lock().unwrap(), Some(HostExit::Failed));
            assert!(runtime.shutdown_within(Duration::from_secs(5)));
        } else {
            assert!(runtime.shutdown_within(Duration::from_secs(5)));
            assert_eq!(*observer.0.lock().unwrap(), Some(HostExit::Completed));
        }
    }

    #[test]
    fn compositor_failure_reports_failed_after_startup() {
        host_terminal_result(true);
    }

    #[test]
    fn normal_cancellation_reports_completed() {
        host_terminal_result(false);
    }

    #[test]
    fn app_observer_records_startup_and_later_compositor_failures() {
        for fail_startup in [true, false] {
            let compositor = super::compositor::start(super::compositor::Config {
                layer_shell: !fail_startup,
                ..Default::default()
            });
            let hypr =
                FakeHyprland::start([("j/clients", "[]".into()), ("j/monitors", "[]".into())]);
            let observer = Arc::new(AppObserver::default());
            let host = Arc::new(PrivateHost {
                host: OverlayHost::new(Some(observer.clone())),
                connection: Mutex::new(Some(compositor.connection())),
                ipc: hypr.ipc(),
            });
            let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
                mode: AccessMode::Overlay,
                preferences: Preferences::default(),
            }));
            let runtime = Runtime::start_with_overlay(fake.backends(), Some(host), true).unwrap();
            if fail_startup {
                until("startup failure", || {
                    observer.evidence().host == AppHostStatus::Failed
                });
            } else {
                until("host startup", || {
                    observer.evidence().host == AppHostStatus::Started
                });
            }
            drop(compositor);
            until("host failure", || {
                observer.evidence().host == AppHostStatus::Failed
            });
            observer.started();
            assert_eq!(observer.evidence().host, AppHostStatus::Failed);
            assert!(runtime.shutdown_within(Duration::from_secs(5)));
        }
    }
}
