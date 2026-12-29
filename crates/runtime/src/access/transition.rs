//! Access mode transitions, setup save workers and monitor worker lifecycle.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, mpsc};

use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::{BackendError, BackendHealth, HealthState};
use crate::monitor::MonitorBackend;
use crate::worker::Capability;

use super::health::{apply_memory_health, apply_policy_health};
use super::{AccessBackend, AccessIntent, AccessState, Event, PersistedSetup};

pub(crate) fn handle(
    state: &mut AccessState,
    backend: &Arc<dyn AccessBackend>,
    id: IntentId,
    intent: AccessIntent,
    cleanup: Option<Arc<dyn crate::kiosk_poller::KioskBackend>>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if state.pending {
        state.queued.push_back((id, intent));
        return Outcome::Accepted;
    }
    match intent {
        AccessIntent::SetMasteryMarks(on) => {
            let setup = state.with(|s| s.preferences.mastery_marks = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetRivenOverlay(on) => {
            let setup = state.with(|s| s.preferences.riven_overlay = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetKioskOverlay(on) => {
            let setup = state.with(|s| s.preferences.kiosk_overlay = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetRelicOverlay(on) => {
            let setup = state.with(|s| s.preferences.relic_overlay = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetWhisperNotifications(on) => {
            let setup = state.with(|s| s.preferences.whisper_notifications = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetTradeSalePrompts(on) => {
            let setup = state.with(|s| s.preferences.trade_sale_prompts = on);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::SetAccessMode(mode) => {
            if mode == state.mode() && state.setup.is_some() && state.note.is_none() {
                return Outcome::Done;
            }
            let setup = state.with(|s| s.mode = mode);
            save_setup(state, backend, id, setup, cleanup, ctx)
        }
        AccessIntent::RecheckMemoryAccess => {
            let policy = ctx.policy();
            if !state.suspended && policy.allows(Capability::ProcessMemory) {
                state.memory = backend.memory_access();
            }
            let memory = state.memory;
            ctx.update_health(|health| apply_memory_health(health, memory, policy));
            Outcome::Done
        }
        AccessIntent::AuthorizeScreenCapture => {
            if !ctx.policy().allows(Capability::Capture) {
                return Outcome::Failed(IntentError::Denied(
                    "the current access mode prohibits this work",
                ));
            }
            if backend.portal_capture_status().is_none() {
                return Outcome::Failed(IntentError::Backend(BackendError::Refused(
                    "screen capture authorization is unavailable",
                )));
            }
            let backend = Arc::clone(backend);
            match ctx.spawn(
                "capture-authorization",
                Capability::Capture,
                Some(id),
                core::Event::Access(Event::CaptureAuthorized {
                    id,
                    result: Err(BackendError::Refused("screen capture authorization failed")),
                }),
                move |cancel| {
                    core::Event::Access(Event::CaptureAuthorized {
                        id,
                        result: backend.authorize_screen_capture(cancel),
                    })
                },
            ) {
                Ok(()) => Outcome::Accepted,
                Err(error) => Outcome::Failed(error),
            }
        }
    }
}

/// Join retired workers and persist in one serial worker, while the core keeps serving commands.
fn save_setup(
    state: &mut AccessState,
    backend: &Arc<dyn AccessBackend>,
    id: IntentId,
    setup: PersistedSetup,
    cleanup: Option<Arc<dyn crate::kiosk_poller::KioskBackend>>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let current = state.mode();
    if setup.mode > current && !state.suspended {
        return save_upgrade(state, backend, id, setup, ctx);
    }
    let mode_change = setup.mode != current || state.suspended;
    let downgrade = setup.mode < current;
    let retire_overlay = (downgrade && current.policy().acquire_inventory) || state.suspended;
    let retire_capture =
        (downgrade || state.suspended) && backend.portal_capture_status().is_some();
    let (send, receive) = mpsc::sync_channel(1);
    let save_backend = Arc::clone(backend);
    let failed = BackendError::Store("the setup worker failed unexpectedly".into());
    let cleanup_attempted = cleanup.is_some();
    let spawn = ctx.spawn(
        "setup-save",
        Capability::Network,
        Some(id),
        core::Event::Access(Event::SetupFinished {
            id,
            setup,
            downgrade,
            mode_change,
            stopped: Vec::new(),
            joined: false,
            cleanup_attempted,
            cleanup_failed: true,
            saved: Err(failed.clone()),
        }),
        move |_| {
            let stopped = receive
                .recv()
                .map(crate::worker::Retiring::join)
                .unwrap_or_default();
            let cleaned = panic::catch_unwind(AssertUnwindSafe(|| {
                if retire_capture {
                    save_backend.stop_screen_capture();
                }
                if let Some(cleanup) = cleanup {
                    cleanup.release();
                }
            }))
            .map_err(|_| BackendError::Store("capture release failed unexpectedly".into()));
            let cleanup_failed = cleaned.is_err();
            let saved = cleaned.and_then(|()| {
                panic::catch_unwind(AssertUnwindSafe(|| save_backend.save_setup(&setup)))
                    .unwrap_or(Err(failed))
            });
            core::Event::Access(Event::SetupFinished {
                id,
                setup,
                downgrade,
                mode_change,
                stopped,
                joined: true,
                cleanup_attempted,
                cleanup_failed,
                saved,
            })
        },
    );
    if let Err(error) = spawn {
        if downgrade || state.suspended {
            state.monitor.retire();
            if downgrade {
                state.setup = Some(setup);
            }
            state.suspended = true;
            state.note = Some("not saved, will return to the previous mode on restart: setup worker could not start".into());
            ctx.cancel_retained(state.policy(), mode_change, retire_capture, retire_overlay);
            if retire_capture {
                backend.stop_screen_capture();
            }
            ctx.publish(SliceUpdate::Setup(Arc::new(state.slice())));
        }
        return Outcome::Failed(error);
    }
    state.pending = true;
    if mode_change {
        state.monitor.retire();
    }
    if downgrade {
        state.setup = Some(setup);
    }
    let retiring = ctx.retire_for_transition(
        if downgrade {
            setup.mode.policy()
        } else {
            current.policy()
        },
        mode_change,
        retire_capture,
        retire_overlay,
    );
    if let Err(error) = send.send(retiring) {
        // Retain the handles if the receiver fails; their completions will be discarded.
        ctx.restore_retired(error.0);
        state.suspended = true;
    }
    Outcome::Accepted
}

/// The `SetupFinished` event an upgrade reports: never a downgrade, never any capture cleanup.
fn upgrade_finished(
    id: IntentId,
    setup: PersistedSetup,
    mode_change: bool,
    stopped: Vec<IntentId>,
    joined: bool,
    saved: Result<(), BackendError>,
) -> core::Event {
    core::Event::Access(Event::SetupFinished {
        id,
        setup,
        downgrade: false,
        mode_change,
        stopped,
        joined,
        cleanup_attempted: false,
        cleanup_failed: false,
        saved,
    })
}

/// An upgrade saves before retiring its old monitor. The same worker then joins it off-core.
fn save_upgrade(
    state: &mut AccessState,
    backend: &Arc<dyn AccessBackend>,
    id: IntentId,
    setup: PersistedSetup,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    let (send, receive) = mpsc::sync_channel::<crate::worker::Retiring>(1);
    let commands = ctx.command_sender();
    let backend = Arc::clone(backend);
    let failed = BackendError::Store("the setup worker failed unexpectedly".into());
    let fallback = upgrade_finished(id, setup, false, Vec::new(), true, Err(failed.clone()));
    match ctx.spawn(
        "setup-upgrade",
        Capability::Network,
        Some(id),
        fallback,
        move |_| {
            let saved = panic::catch_unwind(AssertUnwindSafe(|| backend.save_setup(&setup)))
                .unwrap_or(Err(failed.clone()));
            if let Err(error) = saved {
                return upgrade_finished(id, setup, false, Vec::new(), true, Err(error));
            }
            if commands.send(core::Command::UpgradeSaved(id)).is_ok()
                && let Ok(retiring) = receive.recv()
            {
                return upgrade_finished(id, setup, true, retiring.join(), true, Ok(()));
            }
            upgrade_finished(id, setup, false, Vec::new(), false, Err(failed))
        },
    ) {
        Ok(()) => {
            state.pending = true;
            state.upgrade = Some((id, send));
            Outcome::Accepted
        }
        Err(error) => Outcome::Failed(error),
    }
}

/// Begin joining the old monitor only once the upgrade is safely on disk.
pub(crate) fn on_upgrade_saved(state: &mut AccessState, id: IntentId, ctx: &mut Ctx<'_>) {
    let Some((pending, send)) = state.upgrade.take() else {
        return;
    };
    if pending != id {
        state.upgrade = Some((pending, send));
        return;
    }
    state.monitor.retire();
    let retiring = ctx.retire_for_transition(state.policy(), true, false, false);
    if let Err(error) = send.send(retiring) {
        ctx.restore_retired(error.0);
        state.suspended = true;
    }
}

/// Release the upgrade worker if shutdown overtakes its saved notification.
pub(crate) fn abort_upgrade(state: &mut AccessState) {
    state.upgrade.take();
}

/// Called at startup and after every effective policy change, with `ctx.policy()` the new
/// policy. Retires the live monitor generation, joins its worker, resets what it observed and
/// starts a new generation if the policy still observes the game.
pub(crate) fn on_policy(
    state: &mut AccessState,
    monitor: &Arc<dyn MonitorBackend>,
    backend: &Arc<dyn AccessBackend>,
    ctx: &mut Ctx<'_>,
) {
    state.monitor.retire();
    ctx.stop_capability(Capability::ProcessPresence);
    let policy = ctx.policy();
    if policy.allows(Capability::ProcessMemory) {
        state.memory = backend.memory_access();
    }
    let memory = state.memory;
    ctx.update_health(|health| {
        health.game_running = false;
        health.game_presence_observed = false;
        apply_policy_health(health, policy);
        apply_memory_health(health, memory, policy);
    });
    if !policy.allows(Capability::ProcessPresence) {
        return;
    }
    let generation = state.monitor.begin();
    let id = generation.id();
    let sink = ctx.sink(generation);
    let monitor = Arc::clone(monitor);
    let spawned = ctx.spawn(
        "monitor",
        Capability::ProcessPresence,
        None,
        core::Event::Access(Event::MonitorExited {
            generation: id,
            panicked: true,
        }),
        move |cancel| {
            let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
                monitor.run_with_private_history(
                    sink,
                    cancel,
                    policy.allows(Capability::ProcessMemory),
                )
            }))
            .is_err();
            core::Event::Access(Event::MonitorExited {
                generation: id,
                panicked,
            })
        },
    );
    if spawned.is_err() {
        state.monitor.retire();
        ctx.update_health(|health| {
            health.log_monitor = BackendHealth::new(
                HealthState::Failed,
                "the game monitor could not start a thread",
            );
        });
    }
}

pub(crate) fn on_event(state: &mut AccessState, event: Event, ctx: &mut Ctx<'_>) -> bool {
    match event {
        Event::CaptureAuthorized { id, result } => {
            ctx.complete(
                id,
                match result {
                    Ok(()) => Outcome::Done,
                    Err(error) => Outcome::Failed(error.into()),
                },
            );
            false
        }
        Event::MonitorExited {
            generation,
            panicked,
        } => {
            if !state.monitor.is_live(generation) {
                return false;
            }
            state.monitor.retire();
            let message = if panicked {
                "the game monitor crashed"
            } else {
                "the game monitor stopped unexpectedly"
            };
            ctx.update_health(|health| {
                health.game_running = false;
                health.game_presence_observed = false;
                health.log_monitor = BackendHealth::new(HealthState::Failed, message);
            });
            false
        }
        Event::SetupFinished {
            id,
            setup,
            downgrade,
            mode_change,
            stopped,
            joined,
            cleanup_attempted: _,
            cleanup_failed,
            saved,
        } => {
            state.pending = false;
            state.upgrade = None;
            state.suspended = !joined || cleanup_failed;
            for intent in stopped {
                ctx.complete(intent, Outcome::Failed(IntentError::Cancelled));
            }
            if saved.is_ok() || downgrade {
                state.setup = Some(setup);
                state.note = saved.as_ref().err().map(|error| {
                    format!("not saved, will return to the previous mode on restart: {error}")
                });
                ctx.publish(SliceUpdate::Setup(Arc::new(state.slice())));
            }
            ctx.complete(
                id,
                match saved {
                    Ok(()) => Outcome::Done,
                    Err(error) => Outcome::Failed(error.into()),
                },
            );
            mode_change && joined && !cleanup_failed
        }
    }
}
