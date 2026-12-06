//! Ducat Kiosk worker spawning, visit shutdown and capture retirement plumbing.

use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use crate::access::AccessPolicy;
use crate::core::Ctx;
use crate::model::{BackendHealth, HealthState};
use crate::worker::{CancelToken, Capability};

use super::{Event, KioskBackend, KioskCancel, KioskPoll, KioskPollerState, LookFailure, clear};

pub(super) fn start_waiting(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    ctx: &mut Ctx<'_>,
) {
    if !ctx.policy().allows(Capability::Capture) {
        return;
    }
    let Some(visit) = state.visit.as_mut() else {
        return;
    };
    if visit.started || visit.closing.is_some() || visit.look_cancel.is_some() {
        return;
    }
    if backend.needs_catalogue() && state.catalogue.is_none() {
        if state.catalogue_failed {
            ctx.update_health(|h| {
                h.kiosk = BackendHealth::new(
                    HealthState::Failed,
                    "The relic catalogue could not be loaded; refresh item data to retry",
                )
            });
        }
        return;
    }
    let session = visit.session;
    visit.look_cancel = Some(CancelToken::new());
    let source = Arc::clone(backend);
    let catalogue = state.catalogue.clone();
    if ctx
        .spawn(
            "kiosk-start",
            Capability::Capture,
            None,
            crate::core::Event::KioskPoller(Event::Panicked { session }),
            move |_| {
                crate::core::Event::KioskPoller(Event::Started {
                    session,
                    result: source.start_with_catalogue(catalogue),
                })
            },
        )
        .is_err()
    {
        ctx.update_health(|h| {
            h.kiosk = BackendHealth::new(HealthState::Failed, "the kiosk poll could not start")
        });
        end(state, backend, ctx);
    }
}

pub(super) fn spawn_look(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    poll: Box<dyn KioskPoll>,
    ctx: &mut Ctx<'_>,
) {
    let Some(visit) = state.visit.as_mut() else {
        return;
    };
    let session = visit.session;
    let look_cancel = CancelToken::new();
    visit.look_cancel = Some(look_cancel.clone());
    let mut poll = Some(poll);
    let spawned = ctx.spawn(
        "kiosk-poll",
        Capability::Capture,
        None,
        crate::core::Event::KioskPoller(Event::Panicked { session }),
        {
            let poll = poll.take();
            move |cancel| {
                let mut poll = poll.expect("the poll moves into its worker once");
                let cancel = KioskCancel::new(cancel, &look_cancel);
                let result = panic::catch_unwind(AssertUnwindSafe(|| poll.look(&cancel)))
                    .unwrap_or_else(|_| Err(LookFailure::new("the kiosk reader panicked")));
                crate::core::Event::KioskPoller(Event::Looked {
                    session,
                    poll,
                    result: Box::new(result),
                })
            }
        },
    );
    if spawned.is_err() {
        ctx.update_health(|h| {
            h.kiosk = BackendHealth::new(HealthState::Failed, "the kiosk poll could not start");
        });
        end(state, backend, ctx);
    }
}

/// The grace passed with no reopen: the visit is over.
pub(super) fn stop(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    ctx: &mut Ctx<'_>,
) {
    end(state, backend, ctx);
    ctx.update_health(|h| {
        let last_success = h.kiosk.last_success;
        h.kiosk = BackendHealth::new(HealthState::Idle, "the kiosk is closed")
            .with_last_success(last_success);
    });
}

/// Drops the visit, releases the capture session and clears the slice.
pub(super) fn end(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    ctx: &mut Ctx<'_>,
) {
    if let Some(visit) = state.visit.take() {
        if let Some(closing) = visit.closing {
            closing.cancel.cancel();
        }
        let source = Arc::clone(backend);
        state.releasing = true;
        state.release_backend = Some(Arc::clone(backend));
        if ctx
            .spawn(
                "kiosk-release",
                Capability::Capture,
                None,
                crate::core::Event::KioskPoller(Event::ReleaseFailed),
                move |_| {
                    source.release();
                    crate::core::Event::KioskPoller(Event::Released)
                },
            )
            .is_err()
        {
            ctx.update_health(|h| {
                h.kiosk = BackendHealth::new(
                    HealthState::Failed,
                    "the kiosk capture could not be released",
                )
            });
        }
    }
    state.ready = None;
    state.latencies.clear();
    state.failures = 0;
    clear(state, ctx);
}

/// Withdraw the active visit when the portal source changes.
pub(crate) fn on_source_change(
    state: &mut KioskPollerState,
    backend: &Arc<dyn KioskBackend>,
    ctx: &mut Ctx<'_>,
) {
    if let Some(visit) = &state.visit
        && let Some(cancel) = &visit.look_cancel
    {
        cancel.cancel();
    }
    stop(state, backend, ctx);
}

/// The release required by a transition that prohibits capture.
pub(crate) fn retirement_backend(state: &KioskPollerState) -> Option<Arc<dyn KioskBackend>> {
    state
        .visit
        .as_ref()
        .map(|visit| Arc::clone(&visit.backend))
        .or_else(|| state.release_backend.clone())
}

/// Detach a visit after capture workers have joined; the caller releases it on a worker.
pub(crate) fn prepare_retirement(
    state: &mut KioskPollerState,
    ctx: &mut Ctx<'_>,
) -> Option<Arc<dyn KioskBackend>> {
    state.releasing = false;
    state.reopen_after_release = false;
    let visit = state.visit.take();
    if let Some(visit) = &visit {
        state.release_backend = Some(Arc::clone(&visit.backend));
    }
    if let Some(closing) = visit.as_ref().and_then(|visit| visit.closing.as_ref()) {
        closing.cancel.cancel();
    }
    state.ready = None;
    state.latencies.clear();
    state.failures = 0;
    clear(state, ctx);
    visit.map(|visit| visit.backend)
}

/// Keep a failed release available for the next transition; successful releases need no retry.
pub(crate) fn finish_retirement(state: &mut KioskPollerState, cleanup_failed: bool) {
    if !cleanup_failed {
        state.release_backend = None;
    }
}

/// Called after the access policy changed. Prohibited workers are already joined and their
/// events will never arrive; a downgrade that prohibits capture drops the visit and clears the
/// kiosk slice, and leaves the health row's `Off` state to [`crate::access`].
pub(crate) fn on_policy(state: &mut KioskPollerState, policy: AccessPolicy, ctx: &mut Ctx<'_>) {
    if policy.allows(Capability::Capture) {
        return;
    }
    debug_assert!(
        state.visit.is_none(),
        "capture retirement must release the visit off-core"
    );
    state.ready = None;
    state.latencies.clear();
    state.failures = 0;
    clear(state, ctx);
}
