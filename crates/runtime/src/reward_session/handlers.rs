//! Reward-screen log, worker-event and policy handlers.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use warframe_acquisition::RelicRewardIndex;

use crate::access::AccessPolicy;
use crate::core::Ctx;
use crate::model::{BackendHealth, HealthState};
use crate::monitor::{LogSource, LogStamp, PlayerKey, RewardEvent};
use crate::worker::Capability;

use super::burst::{self, BurstOutcome, Constraint, Evidence, Job, PreReadStage, ReadProgress};
use super::{
    CardSource, ClosedDiagnostics, Event, IDLE, Milestones, OVERDUE_BURST, PoolBasis, ReadCard,
    Resolved, RewardBackend, RewardCard, RewardPhase, RewardSessionState, Screen, Timings, judge,
    millis, set_health,
};

/// A reward screen event from the log. `relics` is the collection's current relic catalogue, for
/// the squad's relic pools; `None` while it is not loaded.
pub(crate) fn on_log(
    state: &mut RewardSessionState,
    backend: &Arc<dyn RewardBackend>,
    event: RewardEvent,
    at: LogStamp,
    relics: Option<Arc<RelicRewardIndex>>,
    ctx: &mut Ctx<'_>,
) {
    tracing::debug!(?event, ?at, "reward screen event from the log");
    if !backend.is_available() || !ctx.policy().allows(Capability::Capture) {
        return;
    }
    let received = at.observed_at.unwrap_or_else(Instant::now);
    let is_trigger = matches!(
        &event,
        RewardEvent::Opened | RewardEvent::Choices { .. } | RewardEvent::ResponsesComplete { .. }
    );
    let is_count = matches!(&event, RewardEvent::Choices { .. });
    match event {
        RewardEvent::RelicsLoaded { relic_paths } => arm(state, relic_paths, relics, ctx),
        RewardEvent::Opened => {
            open_screen(state, relics.as_ref());
            trigger(state, backend, at, ctx);
        }
        RewardEvent::ResponderReceived { .. } | RewardEvent::ResponderExpected { .. } => {}
        RewardEvent::ResponsesComplete {
            screen_order,
            local_reward_path,
            local_player,
            ..
        } => {
            open_screen(state, relics.as_ref());
            let local_slot = local_player
                .as_ref()
                .and_then(|local| screen_order.iter().position(|key: &PlayerKey| key == local));
            learn(
                state,
                Count::Roster((!screen_order.is_empty()).then_some(screen_order.len())),
                local_reward_path.as_deref(),
                local_slot,
            );
            reconcile(state);
            trigger(state, backend, at, ctx);
        }
        RewardEvent::Choices {
            expected_choices,
            local_reward_path,
        } => {
            open_screen(state, relics.as_ref());
            learn(
                state,
                Count::Rendered(expected_choices),
                local_reward_path.as_deref(),
                None,
            );
            reconcile(state);
            trigger(state, backend, at, ctx);
        }
        RewardEvent::Closed => close(state, ctx),
    }
    if is_trigger && let Some(screen) = &mut state.screen {
        if screen.milestones.trigger_received.is_none() {
            screen.milestones.trigger_received = Some(received);
            screen.milestones.trigger_source = Some(at.source);
            if at.source == LogSource::EeLog && at.observed_at.is_some() {
                screen.milestones.trigger_staleness_estimate_ms = Some(at.stale_ms);
            }
        }
        if is_count && screen.milestones.count_received.is_none() {
            screen.milestones.count_received = Some(received);
            screen.milestones.count_source = Some(at.source);
        }
    }
    state.publish(ctx);
}

/// The squad's relics are loaded: build the pool, and say what a later read will match against.
fn arm(
    state: &mut RewardSessionState,
    relic_paths: Vec<String>,
    relics: Option<Arc<RelicRewardIndex>>,
    ctx: &mut Ctx<'_>,
) {
    state.relic_paths = relic_paths;
    state.armed = true;
    let candidates = state.candidates(relics.as_ref());
    state.pool = candidates.basis;
    if let Some(screen) = &state.screen {
        // Late relics grow the pool of a screen that is already up.
        burst::update(&screen.evidence, |e| e.candidates = Arc::clone(&candidates));
    }
    match candidates.basis {
        PoolBasis::Squad => set_health(ctx, HealthState::Idle, IDLE),
        PoolBasis::Everything => set_health(
            ctx,
            HealthState::Degraded,
            "The squad's relics list no rewards; cards are read against every relic reward",
        ),
        PoolBasis::None => set_health(
            ctx,
            HealthState::Degraded,
            "The relic catalogue is not loaded; reward cards cannot be read yet",
        ),
    }
}

/// Starts a screen unless one is up. Candidates are rebuilt: the catalogue may have loaded since
/// the squad did.
fn open_screen(state: &mut RewardSessionState, relics: Option<&Arc<RelicRewardIndex>>) {
    let candidates = state.candidates(relics);
    if let Some(screen) = &state.screen {
        if burst::snapshot(&screen.evidence).candidates != candidates {
            burst::update(&screen.evidence, |e| e.candidates = candidates);
        }
        return;
    }
    state.last_screen += 1;
    state.screen = Some(Screen {
        id: state.last_screen,
        evidence: Arc::new(Mutex::new(Evidence {
            constraint: Constraint::default(),
            candidates,
            revision: 1,
            closed: false,
            read_progress: ReadProgress::default(),
        })),
        burst: None,
        local_slot: None,
        phase: RewardPhase::Reading,
        read: Vec::new(),
        win32_window: None,
        window_geometry: None,
        cards: Vec::new(),
        interface: None,
        timings: None,
        log_stale_ms: 0,
        milestones: Milestones::default(),
    });
}

/// A card count the log gave.
enum Count {
    /// How many players answered: provisional.
    Roster(Option<usize>),
    /// How many cards are rendered: final.
    Rendered(usize),
}

/// Adds what the log said to the open screen.
fn learn(
    state: &mut RewardSessionState,
    count: Count,
    local_reward_path: Option<&str>,
    local_slot: Option<usize>,
) {
    let Some(screen) = state.screen.as_mut() else {
        return;
    };
    if local_slot.is_some() {
        screen.local_slot = local_slot;
    }
    burst::update(&screen.evidence, |e| {
        match count {
            Count::Roster(roster) => {
                if roster.is_some() {
                    e.constraint.roster = roster;
                }
            }
            Count::Rendered(cards) => e.constraint.expected_choices = Some(cards),
        }
        if let Some(path) = local_reward_path
            && let Some(name) = e.candidates.local_reward_name(path)
        {
            e.constraint.local_reward = Some(name);
        }
    });
}

/// What the log said after the cards were read: a read it contradicts is withdrawn (and read
/// again), one it agrees with takes the log's word on which card is the local player's.
fn reconcile(state: &mut RewardSessionState) {
    let Some(screen) = state.screen.as_mut() else {
        return;
    };
    if screen.phase != RewardPhase::Resolved {
        return;
    }
    let constraint = burst::snapshot(&screen.evidence).constraint;
    if judge(&screen.read, &constraint).is_err() {
        screen.phase = RewardPhase::Reading;
        screen.read.clear();
        screen.win32_window = None;
        screen.window_geometry = None;
        screen.cards.clear();
        screen.interface = None;
        screen.timings = None;
        screen.milestones.successful_burst_started = None;
        screen.milestones.capture_started = None;
        screen.milestones.capture_duration = None;
        screen.milestones.ocr_duration = None;
        state.observer.miss();
    } else {
        screen.cards = build_cards(
            &screen.read,
            constraint.local_reward.as_deref(),
            screen.local_slot,
        );
    }
}

/// Starts a burst unless the screen is read, one is running, or there is nothing to read.
fn trigger(
    state: &mut RewardSessionState,
    backend: &Arc<dyn RewardBackend>,
    at: LogStamp,
    ctx: &mut Ctx<'_>,
) {
    let Some(screen) = state.screen.as_mut() else {
        return;
    };
    if screen.phase == RewardPhase::Resolved {
        return;
    }
    if let Some(started) = screen.burst {
        // One burst at a time, always: two workers would share the screen's grabs and releases.
        // The worker bounds itself; if it has not reported back, say so and wait.
        if started.elapsed() > OVERDUE_BURST {
            set_health(
                ctx,
                HealthState::Degraded,
                "A reward read is taking longer than expected",
            );
        }
        return;
    }
    let evidence = burst::snapshot(&screen.evidence);
    if evidence.constraint.solo() {
        evidence.read_progress.stage(PreReadStage::Solo);
        // A solo run: one card is no choice, and the screen is not read at all.
        screen.phase = RewardPhase::Unread;
        set_health(
            ctx,
            HealthState::Idle,
            "Solo reward screen: nothing to read",
        );
        return;
    }
    if evidence.candidates.basis == PoolBasis::None {
        evidence.read_progress.stage(PreReadStage::NoCatalogue);
        screen.phase = RewardPhase::Unread;
        set_health(
            ctx,
            HealthState::Degraded,
            "The relic catalogue is not loaded; reward cards cannot be read",
        );
        return;
    }
    screen.phase = RewardPhase::Reading;
    evidence.read_progress.stage(PreReadStage::StartingWorker);
    let job = Job {
        session: screen.id,
        backend: Arc::clone(backend),
        evidence: Arc::clone(&screen.evidence),
        revision: evidence.revision,
        triggered: Instant::now(),
    };
    screen.log_stale_ms = at.stale_ms;
    match ctx.spawn(
        "reward-session",
        Capability::Capture,
        None,
        crate::Event::RewardSession(Event::Panicked {
            session: screen.id,
            revision: evidence.revision,
        }),
        move |cancel| crate::Event::RewardSession(Event::Burst(burst::run(&job, cancel))),
    ) {
        Ok(()) => {
            screen.burst = Some(Instant::now());
            if evidence.candidates.basis == PoolBasis::Everything {
                set_health(
                    ctx,
                    HealthState::Degraded,
                    "Reading the reward screen against every relic reward (the squad's relics are unknown)",
                );
            } else {
                set_health(ctx, HealthState::Idle, "Reading the reward screen");
            }
        }
        Err(error) => {
            evidence
                .read_progress
                .stage(PreReadStage::WorkerStartFailed);
            tracing::debug!(%error, "reward burst not started");
            if ctx.policy().allows(Capability::Capture) {
                set_health(
                    ctx,
                    HealthState::Failed,
                    "The reward reader could not start a thread",
                );
            }
        }
    }
}

fn close(state: &mut RewardSessionState, ctx: &mut Ctx<'_>) {
    let closed = state
        .screen
        .as_ref()
        .map(|screen| {
            let read_progress = burst::snapshot(&screen.evidence).read_progress;
            let attempts = read_progress.snapshot();
            let mut milestones = screen.milestones;
            milestones.first_read_started = attempts.first_read_started;
            milestones.attempts = attempts.attempts;
            ClosedDiagnostics {
                session: screen.id,
                milestones,
                read_progress,
            }
        })
        .or_else(|| state.last_closed.clone());
    state.reset();
    state.last_closed = closed;
    set_health(ctx, HealthState::Idle, IDLE);
}

pub(crate) fn on_event(
    state: &mut RewardSessionState,
    backend: &Arc<dyn RewardBackend>,
    event: Event,
    ctx: &mut Ctx<'_>,
) {
    let finished = match event {
        Event::Burst(finished) => finished,
        Event::Panicked { session, revision } => {
            if let Some(screen) = state.screen.as_mut().filter(|screen| screen.id == session) {
                screen.burst = None;
                screen.phase = RewardPhase::Unread;
                let newer_evidence = burst::snapshot(&screen.evidence).revision != revision;
                set_health(
                    ctx,
                    HealthState::Failed,
                    "The reward reader failed unexpectedly",
                );
                if newer_evidence {
                    trigger(state, backend, LogStamp::default(), ctx);
                }
                state.publish(ctx);
            }
            return;
        }
    };
    let Some(screen) = state
        .screen
        .as_mut()
        .filter(|screen| screen.id == finished.session)
    else {
        tracing::debug!("reward read of an earlier screen dropped");
        return;
    };
    screen.burst = None;
    screen.milestones.attempts = screen.milestones.attempts.saturating_add(finished.attempts);
    if screen.milestones.first_read_started.is_none() {
        screen.milestones.first_read_started = finished.first_read_started;
    }
    let newer_evidence = burst::snapshot(&screen.evidence).revision != finished.revision;
    match finished.outcome {
        BurstOutcome::Resolved(resolved) => resolved_read(state, backend, resolved, ctx),
        BurstOutcome::Exhausted { reason, attempts } => {
            screen.phase = RewardPhase::Unread;
            tracing::debug!(attempts, "reward burst gave up");
            set_health(
                ctx,
                HealthState::Degraded,
                format!("The reward screen was not read: {reason}"),
            );
            // Evidence that arrived after the worker's last look deserves a burst of its own.
            if newer_evidence {
                trigger(state, backend, LogStamp::default(), ctx);
            }
        }
        BurstOutcome::Unavailable(reason) => {
            screen.phase = RewardPhase::Unread;
            set_health(
                ctx,
                HealthState::Failed,
                format!("Reward recognition is unavailable: {reason}"),
            );
            if newer_evidence {
                trigger(state, backend, LogStamp::default(), ctx);
            }
        }
        BurstOutcome::Solo => {
            screen.phase = RewardPhase::Unread;
            set_health(
                ctx,
                HealthState::Idle,
                "Solo reward screen: nothing to read",
            );
            if newer_evidence {
                trigger(state, backend, LogStamp::default(), ctx);
            }
        }
        BurstOutcome::Cancelled => {}
    }
    state.publish(ctx);
}

fn resolved_read(
    state: &mut RewardSessionState,
    backend: &Arc<dyn RewardBackend>,
    resolved: Resolved,
    ctx: &mut Ctx<'_>,
) {
    // The worker judged the read against the evidence it saw; the log may have said more since.
    if let Some(screen) = state.screen.as_mut() {
        let constraint = burst::snapshot(&screen.evidence).constraint;
        if let Err(withheld) = judge(&resolved.cards, &constraint) {
            tracing::debug!(
                reason = withheld.reason(),
                "reward read withdrawn before publication"
            );
            screen.phase = RewardPhase::Reading;
            trigger(state, backend, LogStamp::default(), ctx);
            return;
        }
    }
    let transition = state.observer.observe(resolved.cards.clone());
    let Some(screen) = state.screen.as_mut() else {
        return;
    };
    if !transition.publish {
        screen.phase = RewardPhase::Unread;
        return;
    }
    let evidence = burst::snapshot(&screen.evidence);
    screen.read.clone_from(&resolved.cards);
    screen.win32_window = resolved.win32_window;
    screen.window_geometry = resolved.window_geometry;
    screen.cards = build_cards(
        &resolved.cards,
        evidence.constraint.local_reward.as_deref(),
        screen.local_slot,
    );
    screen.phase = RewardPhase::Resolved;
    screen.interface = Some(resolved.interface);
    screen.milestones.successful_burst_started = Some(resolved.burst_started);
    screen.milestones.capture_started = resolved
        .burst_started
        .checked_add(resolved.trigger_to_capture);
    screen.milestones.capture_duration = Some(resolved.capture);
    screen.milestones.ocr_duration = Some(resolved.ocr);
    screen.timings = Some(Timings {
        trigger_to_capture_ms: millis(resolved.trigger_to_capture),
        capture_ms: millis(resolved.capture),
        ocr_ms: millis(resolved.ocr),
        attempts: resolved.attempts,
        log_stale_ms: screen.log_stale_ms,
    });
    // The row names the source and a bounded time, never a card.
    let elapsed = millis(resolved.elapsed).min(60_000);
    let (state_of_row, message) = if evidence.candidates.basis == PoolBasis::Squad {
        (
            HealthState::Ready,
            format!("OCR reward reader ready ({elapsed} ms)"),
        )
    } else {
        (
            HealthState::Degraded,
            format!("OCR reward reader ready ({elapsed} ms), read against every relic reward"),
        )
    };
    if ctx.policy().allows(Capability::Capture) {
        let stamp = platform::unix_now().unwrap_or(0);
        ctx.update_health(|health| {
            health.rewards =
                BackendHealth::new(state_of_row, message).with_last_success(Some(stamp));
        });
    }
}

/// The cards in screen order. The card the log's reward names is the local one and takes the
/// log as its source; without the player order, the one card that names it is.
fn build_cards(
    read: &[ReadCard],
    local_reward: Option<&str>,
    local_slot: Option<usize>,
) -> Vec<RewardCard> {
    let matching: Vec<usize> = local_reward
        .map(|local| {
            read.iter()
                .enumerate()
                .filter(|(_, card)| burst::names_logged_reward(&card.name, local))
                .map(|(i, _)| i)
                .collect()
        })
        .unwrap_or_default();
    let local = match local_slot {
        Some(slot) if slot < read.len() => Some(slot),
        _ if matching.len() == 1 => matching.first().copied(),
        _ => None,
    };
    read.iter()
        .enumerate()
        .map(|(i, card)| {
            let is_local = local == Some(i);
            let confirmed = is_local && matching.contains(&i);
            RewardCard {
                name: card.name.clone(),
                source: if confirmed {
                    CardSource::Log
                } else {
                    CardSource::Ocr
                },
                confidence: if confirmed { 1.0 } else { card.confidence },
                is_local,
            }
        })
        .collect()
}

/// Called after the access policy changed. Prohibited workers are already joined and their
/// events will never arrive; a downgrade that prohibits capture clears the reward slice. The
/// `rewards` row is `Off` already ([`crate::access::apply_policy_health`]) and stays so.
pub(crate) fn on_policy(state: &mut RewardSessionState, policy: AccessPolicy, ctx: &mut Ctx<'_>) {
    if policy.allows(Capability::Capture) {
        return;
    }
    state.reset();
    state.publish(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(names: &[&str]) -> Vec<ReadCard> {
        names.iter().map(|n| ReadCard::certain(*n)).collect()
    }

    #[test]
    fn the_local_card_takes_the_log_as_its_source() {
        let cards = build_cards(
            &[
                ReadCard {
                    name: "Braton Prime Barrel".into(),
                    confidence: 0.9,
                },
                ReadCard {
                    name: "2X Forma Blueprint".into(),
                    confidence: 0.8,
                },
            ],
            Some("Forma Blueprint"),
            Some(1),
        );
        assert_eq!(cards[0].source, CardSource::Ocr);
        assert!(!cards[0].is_local);
        assert!((cards[0].confidence - 0.9).abs() < f32::EPSILON);
        assert_eq!(cards[1].source, CardSource::Log);
        assert!(cards[1].is_local);
        assert!((cards[1].confidence - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn without_the_player_order_the_one_card_naming_the_local_reward_is_local() {
        let cards = build_cards(&read(&["A", "B", "C"]), Some("B"), None);
        assert_eq!(
            cards.iter().map(|c| c.is_local).collect::<Vec<_>>(),
            [false, true, false]
        );
        let none = build_cards(&read(&["A", "B"]), None, None);
        assert!(
            none.iter()
                .all(|c| !c.is_local && c.source == CardSource::Ocr)
        );
    }

    #[test]
    fn a_local_slot_whose_card_the_log_does_not_name_stays_an_ocr_card() {
        let cards = build_cards(&read(&["A", "B"]), Some("B"), Some(0));
        assert!(cards[0].is_local);
        assert_eq!(cards[0].source, CardSource::Ocr);
        assert_eq!(cards[1].source, CardSource::Ocr);
    }
}
