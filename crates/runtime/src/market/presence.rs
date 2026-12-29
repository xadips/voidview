//! The presence socket, as the runtime sees it.
//!
//! The connection itself lives on a thread of its own (`warframe_status::StatusLink` in
//! production) and closes when its last handle drops. The runtime-visible worker is a watcher: it
//! holds a handle, reports each change of the committed status, and stops on cancellation, on
//! sign-out and on shutdown, dropping its handle as it goes.

use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;

use warframe_status::Presence;

use super::state::PresenceState;
use super::work::Shared;
use super::{
    AtomicBool, BackendError, Capability, ConnectGate, Ctx, Event, Finished, IntentError, IntentId,
    LinkState, MarketBackend, MarketError, MarketState, NOT_LINKED, Ordering, Outcome,
    PanicDetails, PanicScope, core, market_failure, refused,
};

use crate::intent::Secret;
use crate::worker::CancelToken;

const POLL: Duration = Duration::from_millis(100);

/// A held presence connection. Dropping the last handle closes it, which is how the account goes
/// offline: the server has no settable `offline`.
pub trait PresenceLink: Debug + Send + Sync {
    /// What the server last said it committed; `None` until the first answer and while offline.
    fn committed(&self) -> Option<Presence>;
    /// Asks for `status`; never blocks.
    fn set(&self, status: Presence);
    /// Release any credential and stop the connection, including when watchers hold a handle.
    fn close(&self) {}
}

/// Opens presence connections.
pub trait PresenceConnector: Send + Sync {
    /// Returns at once; the connection is made on its own thread and `committed` answers later.
    /// `token` is used for this connection only.
    fn connect(&self, token: &Secret, initial: Presence) -> Arc<dyn PresenceLink>;
}

/// Reports the committed status whenever it differs from `known`, or the link is no longer
/// wanted. The core respawns it after each report.
pub(super) fn watch(
    shared: &Shared,
    link: &dyn PresenceLink,
    epoch: u64,
    link_id: u64,
    known: Option<Presence>,
    cancel: &CancelToken,
) -> Event {
    loop {
        let committed = link.committed();
        if cancel.is_cancelled() || shared.presence_epoch() != epoch || committed != known {
            return Event(Finished::Watched {
                epoch,
                link_id,
                committed,
            });
        }
        cancel.sleep(POLL);
    }
}

impl MarketState {
    /// What presence follows when it follows the game.
    pub(super) fn derived_presence(&self) -> Presence {
        if self.game_running {
            Presence::Ingame
        } else {
            Presence::Online
        }
    }

    /// Goes offline: dropping the handles is how, since the server has no settable `offline`.
    pub(super) fn release_presence(&mut self) {
        self.advance_presence();
        self.presence = PresenceState {
            link_id: self.presence.link_id,
            ..PresenceState::default()
        };
    }

    pub(super) fn advance_presence(&mut self) -> u64 {
        let (epoch, link) = self.shared.next_presence_epoch();
        self.retirement_revision += 1;
        self.retiring.extend(link);
        epoch
    }

    /// Moves a presence that follows the game onto what the game now says.
    pub(super) fn follow_game(&mut self) {
        if !self.presence.auto {
            return;
        }
        let derived = self.derived_presence();
        if self.presence.wanted == Some(derived) {
            return;
        }
        self.presence.wanted = Some(derived);
        if let Some(link) = &self.presence.link {
            link.set(derived);
        }
    }

    pub(super) fn watch(&self, ctx: &mut Ctx<'_>) {
        let Some(link) = self.presence.link.clone() else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let epoch = shared.presence_epoch();
        let link_id = self.presence.link_id;
        let known = self.presence.committed;
        // A failed spawn leaves the view at what it last said; the next change to presence tries
        // again.
        let _ = ctx.spawn(
            "market-presence",
            Capability::Network,
            None,
            core::Event::Market(Event(Finished::Panicked {
                intent: None,
                name: "market-presence",
                scope: PanicScope::Presence {
                    epoch,
                    link_id: Some(link_id),
                    generation: self.account_generation,
                },
                initial_generation: self.shared.generation(),
                linked: Arc::new(AtomicBool::new(false)),
                order: None,
                read_seq: None,
            })),
            move |cancel| {
                core::Event::Market(watch(&shared, link.as_ref(), epoch, link_id, known, cancel))
            },
        );
    }
}

/// Close detached links away from the core and hold affected final outcomes until they close.
pub(crate) fn retire_presence(state: &mut MarketState, ctx: &mut Ctx<'_>) {
    if state.retirement_failed {
        state.release_connect_gates();
        return;
    }
    let links = std::mem::take(&mut state.retiring);
    if links.is_empty() {
        state.release_connect_gates();
        return;
    }
    let fallback = links.clone();
    let spawned = ctx.spawn(
        "presence-retire",
        Capability::Network,
        None,
        core::Event::Market(Event(Finished::PresenceRetired {
            failed: fallback.clone(),
        })),
        move |_| {
            let failed = links
                .into_iter()
                .filter(|link| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| link.close())).is_err()
                })
                .collect();
            core::Event::Market(Event(Finished::PresenceRetired { failed }))
        },
    );
    if spawned.is_ok() {
        state.retirement_count += 1;
    } else {
        state.retiring = fallback;
        state.retirement_failed = true;
    }
    state.release_connect_gates();
}

pub(super) fn set_presence(
    state: &mut MarketState,
    backend: &Arc<dyn MarketBackend>,
    id: IntentId,
    status: Option<Presence>,
    auto: bool,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if state.link != LinkState::Linked {
        return refused(NOT_LINKED);
    }
    let wanted = if auto {
        Some(state.derived_presence())
    } else {
        status
    };
    let Some(wanted) = wanted else {
        state.release_presence();
        return Outcome::Done;
    };
    // A previous request may still be applied after a reversal. Retire that socket so
    // neither its delayed reply nor its old committed value can confirm Offline.
    if !auto
        && wanted == Presence::Invisible
        && state.presence.link.is_some()
        && state.presence.wanted != Some(wanted)
        && state.presence.wanted != state.presence.committed
    {
        state.release_presence();
    }
    state.presence.auto = auto;
    state.presence.wanted = Some(wanted);
    if let Some(link) = &state.presence.link {
        link.set(wanted);
        return Outcome::Done;
    }
    let Some(generation) = state.account_generation else {
        return market_failure(MarketError::Unauthorized);
    };
    let epoch = state.advance_presence();
    let gate =
        if state.retirement_pending() || !state.retiring.is_empty() || state.retirement_failed {
            let ready = CancelToken::new();
            let allowed = Arc::new(AtomicBool::new(false));
            state.connect_gates.push(ConnectGate {
                epoch,
                ready: ready.clone(),
                allowed: Arc::clone(&allowed),
            });
            Some((ready, allowed))
        } else {
            None
        };
    state.connecting.insert(epoch);
    let outcome = state.spawn(
        backend,
        ctx,
        "market-presence-connect",
        id,
        PanicDetails {
            generation: Some(generation),
            ..PanicDetails::default()
        },
        move |work| {
            if let Some((ready, allowed)) = gate {
                while CancelToken::sleep_any(
                    &[&ready, &work.cancel],
                    std::time::Duration::from_secs(86_400),
                ) {}
                if work.cancel.is_cancelled() || !allowed.load(Ordering::SeqCst) {
                    return Finished::Connected {
                        intent: id,
                        epoch,
                        generation: work.generation,
                        initial: wanted,
                        result: Err(MarketError::Unreachable),
                    };
                }
            }
            let result = work.secret().and_then(|secret| {
                secret
                    .map(|secret| {
                        work.shared.connect_presence(
                            epoch,
                            work.backend.presence(),
                            &secret,
                            wanted,
                        )
                    })
                    .ok_or(MarketError::Unauthorized)
            });
            Finished::Connected {
                intent: id,
                epoch,
                generation: work.generation,
                initial: wanted,
                result,
            }
        },
    );
    if outcome != Outcome::Accepted {
        state.connecting.remove(&epoch);
        state.connect_gates.retain(|gate| gate.epoch != epoch);
    }
    outcome
}

/// A later market intent can retry a failed connection retirement.
pub(crate) fn retry_retirement(state: &mut MarketState) {
    state.retirement_failed = false;
}

/// Move the active connection to a worker before the core joins on shutdown.
pub(crate) fn prepare_shutdown(state: &mut MarketState, ctx: &mut Ctx<'_>) {
    state.release_presence();
    retry_retirement(state);
    retire_presence(state, ctx);
}

pub(crate) fn hold_outcomes(
    state: &mut MarketState,
    outcomes: &mut Vec<(IntentId, Outcome)>,
    start: usize,
    active: &[IntentId],
) {
    let mut retained: Vec<(IntentId, Outcome)> = Vec::new();
    let pending = state.retirement_pending();
    for (id, mut outcome) in outcomes.drain(start..) {
        let waits = state.retirement_waiters.contains(&id);
        if waits && outcome.is_final() && pending {
            if !active.contains(&id)
                && !retained
                    .iter()
                    .any(|(other, value)| *other == id && !value.is_final())
            {
                retained.push((id, Outcome::Accepted));
            }
            state.deferred_outcomes.push((id, outcome));
            continue;
        }
        if waits && state.retirement_failed && outcome == Outcome::Done {
            outcome = presence_close_failure();
        }
        if outcome.is_final() {
            state.retirement_waiters.remove(&id);
        }
        retained.push((id, outcome));
    }
    outcomes.extend(retained);
    if !pending {
        for (id, mut outcome) in state.deferred_outcomes.drain(..) {
            if state.retirement_failed && outcome == Outcome::Done {
                outcome = presence_close_failure();
            }
            state.retirement_waiters.remove(&id);
            outcomes.push((id, outcome));
        }
    }
}

fn presence_close_failure() -> Outcome {
    Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
        "the presence connection could not be closed".into(),
    )))
}

pub(crate) fn event_waits_for_retirement(event: &Event) -> bool {
    matches!(
        event.0,
        Finished::Linked { .. } | Finished::SignedOut { .. }
    )
}

pub(crate) fn event_is_write(event: &Event) -> bool {
    matches!(
        event.0,
        Finished::Written { .. }
            | Finished::Panicked {
                name: "market-write",
                ..
            }
    )
}
