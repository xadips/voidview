//! Ducat Kiosk log and worker-event handlers.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform::unix_now;
use warframe_acquisition::RelicRewardIndex;

use crate::core::Ctx;
use crate::model::{BackendHealth, HealthState};
use crate::monitor::{KioskEvent, LogStamp};
use crate::worker::{CancelToken, Capability};

use super::workers::{end, spawn_look, start_waiting, stop};
use super::{
    Closing, Event, FAILED_AFTER, KioskBackend, KioskPoll, KioskPollerState, KioskScroll,
    KioskSlice, KioskState, LATENCY_WINDOW, LookFailure, LookFailureKind, LookReport, StartError,
    Visit, publish,
};

/// A Ducat Kiosk event from the log.
pub(crate) fn on_log(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    event: KioskEvent,
    at: LogStamp,
    catalogue: Option<Arc<RelicRewardIndex>>,
    catalogue_failed: bool,
    ctx: &mut Ctx<'_>,
) {
    state.catalogue = catalogue;
    state.catalogue_failed = catalogue_failed;
    tracing::debug!(?event, ?at, "kiosk event from the log");
    match event {
        KioskEvent::Opened => open(state, backend, ctx),
        KioskEvent::GridPopulated => rebuilt(state, ctx),
        KioskEvent::Closed => close(state, backend, ctx),
    }
}

fn close(state: &mut KioskPollerState, backend: &Arc<dyn KioskBackend>, ctx: &mut Ctx<'_>) {
    if state.releasing {
        state.reopen_after_release = false;
    }
    let Some(visit) = state.visit.as_mut() else {
        return;
    };
    if visit.closing.is_some() {
        visit.reopen_after_expiry = false;
        return;
    }
    if let Some(cancel) = &visit.look_cancel {
        cancel.cancel();
    }
    state.last_grace += 1;
    let generation = state.last_grace;
    let session = visit.session;
    let grace = visit.grace;
    let cancel = CancelToken::new();
    visit.closing = Some(Closing {
        since: Instant::now(),
        generation,
        cancel: cancel.clone(),
    });
    if visit.started {
        state.slice.state = KioskState::Closing;
        publish(state, ctx);
    }
    let spawned = ctx.spawn(
        "kiosk-grace",
        Capability::Capture,
        None,
        crate::core::Event::KioskPoller(Event::GraceExpired {
            session,
            generation,
        }),
        move |worker_cancel| {
            CancelToken::sleep_any(&[&cancel, worker_cancel], grace);
            crate::core::Event::KioskPoller(Event::GraceExpired {
                session,
                generation,
            })
        },
    );
    if spawned.is_err() {
        // No timer can wake us: finish as soon as the in-flight worker returns.
        if let Some(visit) = state.visit.as_mut() {
            if let Some(closing) = visit.closing.as_mut() {
                closing.since = Instant::now() - grace;
            }
            if visit.look_cancel.is_none() {
                stop(state, backend, ctx);
            }
        }
    }
}

fn open(state: &mut KioskPollerState, backend: &Arc<dyn KioskBackend>, ctx: &mut Ctx<'_>) {
    if state.releasing {
        state.reopen_after_release = true;
        return;
    }
    if let Some(visit) = state.visit.as_mut() {
        if let Some(closing) = &visit.closing {
            if closing.since.elapsed() >= visit.grace {
                // Wait for an old in-flight capture to finish before releasing and starting anew.
                if visit.look_cancel.is_some() {
                    visit.reopen_after_expiry = true;
                    return;
                }
                stop(state, backend, ctx);
                state.reopen_after_release = true;
                return;
            } else {
                let closing = visit.closing.take().expect("closing was checked");
                closing.cancel.cancel();
                let poll = visit.poll.take();
                if visit.started {
                    state.slice.state = KioskState::Open;
                }
                rebuilt(state, ctx);
                if let Some(mut poll) = poll {
                    poll.reset();
                    state.visit.as_mut().expect("visit remains").reset = false;
                    spawn_look(state, backend, poll, ctx);
                } else {
                    start_waiting(state, backend, ctx);
                }
                return;
            }
        } else {
            return;
        }
    }
    if !ctx.policy().allows(Capability::Capture) {
        return;
    }
    state.last_attempt += 1;
    let session = state.last_attempt;
    state.failures = 0;
    state.latencies.clear();
    state.ready = None;
    state.visit = Some(Visit {
        session,
        started: false,
        backend: Arc::clone(backend),
        closing: None,
        grace: backend.close_grace(),
        poll: None,
        look_cancel: None,
        reopen_after_expiry: false,
        reset: false,
    });
    start_waiting(state, backend, ctx);
}

/// Supply a newly available index to an open visit. Closing or retired visits cannot start.
pub(crate) fn on_catalogue(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    catalogue: Option<Arc<RelicRewardIndex>>,
    catalogue_failed: bool,
    ctx: &mut Ctx<'_>,
) {
    state.catalogue = catalogue;
    state.catalogue_failed = catalogue_failed;
    start_waiting(state, backend, ctx);
}

/// The grid was rebuilt: anchors and cached reads are stale, and so are the chips.
fn rebuilt(state: &mut KioskPollerState, ctx: &mut Ctx<'_>) {
    let Some(visit) = state.visit.as_mut() else {
        return;
    };
    visit.reset = true;
    if !visit.started || visit.closing.is_some() {
        return;
    }
    state.slice.cells.clear();
    state.slice.basket.clear();
    state.slice.scroll_dy = None;
    state.slice.grid = None;
    state.slice.read_latency = None;
    state.slice.settled_look = None;
    state.slice.settled_session = None;
    state.slice.settled_geometry = None;
    publish(state, ctx);
}

pub(crate) fn on_event(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    event: Event,
    ctx: &mut Ctx<'_>,
) {
    match event {
        Event::Released => {
            state.releasing = false;
            state.release_backend = None;
            if std::mem::take(&mut state.reopen_after_release) {
                open(state, backend, ctx);
            }
        }
        Event::ReleaseFailed => {
            state.releasing = true;
            ctx.update_health(|h| {
                h.kiosk = BackendHealth::new(
                    HealthState::Failed,
                    "the kiosk capture could not be released",
                )
            });
        }
        Event::Started { session, result } => {
            on_started(state, backend, session, result, ctx);
        }
        Event::Panicked { session } => {
            if state
                .visit
                .as_ref()
                .is_some_and(|visit| visit.session == session)
            {
                end(state, backend, ctx);
                ctx.update_health(|h| {
                    h.kiosk = BackendHealth::new(
                        HealthState::Failed,
                        "The kiosk reader failed unexpectedly",
                    )
                });
            }
        }
        Event::GraceExpired {
            session,
            generation,
        } => {
            let Some(visit) = state
                .visit
                .as_ref()
                .filter(|visit| visit.session == session)
            else {
                return;
            };
            if !visit.closing.as_ref().is_some_and(|closing| {
                closing.generation == generation && closing.since.elapsed() >= visit.grace
            }) {
                return;
            }
            if visit.look_cancel.is_none() {
                stop(state, backend, ctx);
            }
        }
        Event::Looked {
            session,
            poll,
            result,
        } => {
            on_looked(state, backend, session, poll, result, ctx);
        }
    }
}

fn on_started(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    session: u64,
    result: Result<Box<dyn KioskPoll>, StartError>,
    ctx: &mut Ctx<'_>,
) {
    let Some(visit) = state
        .visit
        .as_mut()
        .filter(|visit| visit.session == session)
    else {
        return;
    };
    visit.look_cancel = None;
    let mut poll = match result {
        Ok(poll) => poll,
        Err(error) => {
            if let Some(visit) = state.visit.take()
                && let Some(closing) = visit.closing
            {
                closing.cancel.cancel();
            }
            if let StartError::Failed(message) = error {
                tracing::warn!(%message, "the kiosk poll could not start");
                ctx.update_health(|h| h.kiosk = BackendHealth::new(HealthState::Failed, message));
            }
            return;
        }
    };
    if visit
        .closing
        .as_ref()
        .is_some_and(|closing| closing.since.elapsed() >= visit.grace)
    {
        let reopen = visit.reopen_after_expiry;
        stop(state, backend, ctx);
        if reopen {
            open(state, backend, ctx);
        }
        return;
    }
    visit.started = true;
    state.last_session += 1;
    state.slice = KioskSlice {
        session: Some(state.last_session),
        state: if visit.closing.is_some() {
            KioskState::Closing
        } else {
            KioskState::Open
        },
        ..KioskSlice::default()
    };
    ctx.update_health(|h| {
        h.kiosk = BackendHealth::new(HealthState::Idle, "waiting for the first look")
    });
    publish(state, ctx);
    let visit = state.visit.as_mut().expect("visit remains");
    if visit.closing.is_some() {
        visit.poll = Some(poll);
        return;
    }
    if std::mem::take(&mut visit.reset) {
        poll.reset();
    }
    spawn_look(state, backend, poll, ctx);
}

fn on_looked(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    session: u64,
    mut poll: Box<dyn KioskPoll>,
    result: Box<Result<LookReport, LookFailure>>,
    ctx: &mut Ctx<'_>,
) {
    let Some(visit) = state
        .visit
        .as_mut()
        .filter(|visit| visit.session == session)
    else {
        return;
    };
    let cancelled = visit
        .look_cancel
        .take()
        .is_some_and(|token| token.is_cancelled());
    if visit
        .closing
        .as_ref()
        .is_some_and(|closing| closing.since.elapsed() >= visit.grace)
    {
        let reopen = visit.reopen_after_expiry;
        stop(state, backend, ctx);
        if reopen {
            open(state, backend, ctx);
        }
        return;
    }
    if visit.closing.is_some() {
        visit.poll = Some(poll);
        return;
    }
    let rebuilt = std::mem::take(&mut visit.reset);
    if rebuilt {
        poll.reset();
    }
    if !cancelled {
        match *result {
            Ok(mut report) => {
                if rebuilt {
                    report.read = None;
                    report.grid_absent = false;
                }
                looked(state, report, ctx);
            }
            Err(failure) => failed(state, &failure, ctx),
        }
    }
    spawn_look(state, backend, poll, ctx);
}

fn looked(state: &mut KioskPollerState, report: LookReport, ctx: &mut Ctx<'_>) {
    state.failures = 0;
    let mut next = state.slice.clone();
    let same_window = match (&next.settled_geometry, &report.geometry) {
        (Some(previous), Some(current)) => previous.same_capture_window(current),
        (Some(geometry), None) | (None, Some(geometry)) => {
            geometry.x11_window().is_none()
                && geometry.win32_window().is_none()
                && geometry.portal_generation().is_none()
                && geometry.foreign_toplevel().is_none()
        }
        (None, None) => true,
    };
    if report.geometry.is_some() {
        next.geometry = report.geometry;
    }
    if report.scroll != Some(0) || next.scroll.dy != Some(0) {
        next.scroll = KioskScroll {
            look: next.scroll.look + 1,
            dy: report.scroll,
        };
    }
    if report.grid_absent {
        next.cells.clear();
        next.basket.clear();
        next.scroll_dy = None;
        next.grid = None;
        next.read_latency = None;
        next.settled_look = None;
        next.settled_session = None;
        next.settled_geometry = None;
    }
    let read = report.read;
    if let Some(read) = &read {
        next.cells = read.cells.clone();
        next.basket = read.basket.clone();
        next.scroll_dy = Some(read.scroll_dy);
        next.grid = read.grid;
        next.read_latency = Some(report.latency);
    }
    if read.is_some()
        || (report.revalidated
            && same_window
            && report.scroll == Some(0)
            && next.read_latency.is_some()
            && next.scroll_dy.is_some())
    {
        next.settled_look = Some(next.scroll.look);
        next.settled_session = next.session;
        next.settled_geometry = next.geometry.clone();
    }
    next.engine = Some(report.engine.clone());
    next.interface = Some(report.interface.clone());
    if next != state.slice {
        state.slice = next;
        publish(state, ctx);
    }
    if read.is_some() {
        state.latencies.push_back(report.latency);
        if state.latencies.len() > LATENCY_WINDOW {
            state.latencies.pop_front();
        }
        state.ready = Some(format!(
            "{} ({}): look {} ms median over {} reads",
            report.engine,
            report.interface,
            median(&state.latencies).as_millis(),
            state.latencies.len()
        ));
    }
    if let Some(message) = state.ready.clone() {
        let last_success = unix_now();
        ctx.update_health(|h| {
            h.kiosk = BackendHealth::new(HealthState::Ready, message).with_last_success(
                // Only a read is a success worth stamping; a still look keeps the old stamp.
                if read.is_some() {
                    last_success
                } else {
                    h.kiosk.last_success
                },
            );
        });
    }
}

fn failed(state: &mut KioskPollerState, failure: &LookFailure, ctx: &mut Ctx<'_>) {
    state.failures += 1;
    let health_state = if state.failures >= FAILED_AFTER {
        HealthState::Failed
    } else {
        HealthState::Degraded
    };
    tracing::debug!(failures = state.failures, message = %failure.message, "kiosk look failed");
    let message = failure.message.clone();
    let refused = failure.kind == LookFailureKind::OverlayPossible;
    ctx.update_health(|h| {
        let last_success = if refused { None } else { h.kiosk.last_success };
        h.kiosk = BackendHealth::new(health_state, message).with_last_success(last_success);
    });
    let mut cleared = false;
    if refused {
        cleared = !state.slice.cells.is_empty()
            || !state.slice.basket.is_empty()
            || state.slice.scroll_dy.is_some()
            || state.slice.read_latency.is_some()
            || state.slice.geometry.is_some()
            || state.slice.engine.is_some()
            || state.slice.interface.is_some();
        state.ready = None;
        state.latencies.clear();
        state.slice.cells.clear();
        state.slice.basket.clear();
        state.slice.scroll_dy = None;
        state.slice.grid = None;
        state.slice.read_latency = None;
        state.slice.settled_look = None;
        state.slice.settled_session = None;
        state.slice.settled_geometry = None;
        state.slice.geometry = None;
        state.slice.engine = None;
        state.slice.interface = None;
    }
    // Ordinary failures fade the chips while retaining the last good view.
    if state.slice.scroll.dy.is_some() {
        state.slice.scroll = KioskScroll {
            look: state.slice.scroll.look + 1,
            dy: None,
        };
        cleared = true;
    }
    if cleared {
        publish(state, ctx);
    }
}

fn median(latencies: &VecDeque<Duration>) -> Duration {
    let mut sorted: Vec<Duration> = latencies.iter().copied().collect();
    sorted.sort_unstable();
    sorted.get(sorted.len() / 2).copied().unwrap_or_default()
}
