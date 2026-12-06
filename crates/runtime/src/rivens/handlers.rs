//! Riven grading-data intent, worker-event and health handlers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::collection::InventoryBackend;
use crate::core::{self, Ctx};
use crate::intent::{IntentError, IntentId, Outcome};
use crate::model::{BackendError, BackendHealth, HealthState};
use crate::worker::{CancelToken, Capability};

use super::{
    Cached, CachedValue, Event, Fetched, Held, NO_SOURCE, Request, RivenData, RivensIntent,
    RivensState, Source,
};

pub(crate) fn handle(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    id: IntentId,
    intent: RivensIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match intent {
        RivensIntent::SetQuery(query) => {
            state.query = query.normalized();
            state.dirty = true;
            Outcome::Done
        }
        RivensIntent::RefreshData => {
            if !backend
                .riven_data()
                .is_some_and(RivenData::network_available)
            {
                return Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
                    NO_SOURCE.to_owned().into(),
                )));
            }
            refresh_all(state, backend, Some(id), ctx).unwrap_or(Outcome::Accepted)
        }
    }
}

/// Starts (or joins) the fetch of every source. With an `intent` it is registered to complete when
/// they all end, and `None` is returned (it must wait); otherwise the outcome it already has.
fn refresh_all(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    intent: Option<IntentId>,
    ctx: &mut Ctx<'_>,
) -> Option<Outcome> {
    let Some(data) = backend.riven_data().filter(|data| data.network_available()) else {
        return Some(Outcome::Done);
    };
    let now = data.now_unix();
    let mut pending = BTreeSet::new();
    let mut failures = BTreeMap::new();
    for source in Source::ALL {
        match start_fetch(state, backend, source, now, ctx) {
            Ok(()) => {
                pending.insert(source);
            }
            Err(error) => {
                state.set_error(source, error.to_string());
                failures.insert(source, BackendError::Unavailable(error.to_string().into()));
            }
        }
    }
    state.dirty = true;
    update_health(state, ctx);
    match intent {
        Some(intent) if !pending.is_empty() => {
            state.requests.push(Request {
                intent,
                pending,
                failures,
            });
            None
        }
        _ => Some(failed(failures)),
    }
}

fn failed(failures: BTreeMap<Source, BackendError>) -> Outcome {
    match failures.into_values().next() {
        Some(error) => Outcome::Failed(error.into()),
        None => Outcome::Done,
    }
}

/// Starts the fetch of one source unless one is already running.
fn start_fetch(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    source: Source,
    now: u64,
    ctx: &mut Ctx<'_>,
) -> Result<(), IntentError> {
    if state.running.contains(&source) {
        return Ok(());
    }
    let worker = Arc::clone(backend);
    ctx.spawn(
        "riven-fetch",
        Capability::Network,
        None,
        core::Event::Rivens(Event::Panicked(source)),
        move |cancel| core::Event::Rivens(Event::Fetched(fetch(&*worker, source, now, cancel))),
    )?;
    state.running.insert(source);
    state.fetching.insert(source);
    if backend
        .riven_data()
        .is_some_and(RivenData::network_available)
    {
        state.attempts.insert(source, now);
    }
    Ok(())
}

fn fetch(
    backend: &dyn InventoryBackend,
    source: Source,
    now: u64,
    cancel: &CancelToken,
) -> Fetched {
    let unavailable = || BackendError::Unavailable(NO_SOURCE.to_owned().into());
    let data = backend.riven_data();
    let fetched = match source {
        Source::Export => Fetched::Export(
            data.ok_or_else(unavailable)
                .and_then(|data| data.fetch_export(now, cancel)),
        ),
        Source::Sheet => Fetched::Sheet(
            data.ok_or_else(unavailable)
                .and_then(|data| data.fetch_sheet(now, cancel)),
        ),
    };
    let (failed, cancelled) = match &fetched {
        Fetched::Export(result) => (
            result.is_err(),
            matches!(result, Err(BackendError::Cancelled)),
        ),
        Fetched::Sheet(result) => (
            result.is_err(),
            matches!(result, Err(BackendError::Cancelled)),
        ),
    };
    if !cancelled
        && !cancel.is_cancelled()
        && let Some(data) = data.filter(|data| data.network_available())
    {
        data.save_attempt(
            source,
            crate::collection::DatasetAttempt {
                at_unix: now,
                failed,
            },
        );
    }
    fetched
}

/// `CollectionIntent::RefreshItemData` also refreshes the riven data; nothing waits for it.
pub(crate) fn on_refresh_item_data(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    refresh_all(state, backend, None, ctx);
}

/// Called once at startup: reads the caches off the core thread; the staleness policy runs when
/// each read comes back.
pub(crate) fn on_start(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    ctx: &mut Ctx<'_>,
) {
    if backend.riven_data().is_none() {
        return;
    }
    for source in Source::ALL {
        let worker = Arc::clone(backend);
        let spawned = ctx.spawn(
            "riven-cache",
            Capability::Network,
            None,
            core::Event::Rivens(Event::Panicked(source)),
            move |_| {
                let data = worker.riven_data();
                let value = match source {
                    Source::Export => CachedValue::Export(data.and_then(RivenData::cached_export)),
                    Source::Sheet => CachedValue::Sheet(data.and_then(RivenData::cached_sheet)),
                };
                core::Event::Rivens(Event::Cached(Cached {
                    value,
                    attempt: data.and_then(|data| data.cached_attempt(source)),
                }))
            },
        );
        if spawned.is_ok() {
            state.running.insert(source);
        }
    }
    state.dirty = true;
    update_health(state, ctx);
}

pub(crate) fn on_event(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    event: Event,
    ctx: &mut Ctx<'_>,
) {
    state.dirty = true;
    match event {
        Event::Cached(cached) => on_cached(state, backend, cached, ctx),
        Event::Fetched(fetched) => on_fetched(state, fetched, ctx),
        Event::Panicked(source) => {
            let error =
                || BackendError::Unavailable("The riven data worker failed unexpectedly".into());
            let fetched = match source {
                Source::Export => Fetched::Export(Err(error())),
                Source::Sheet => Fetched::Sheet(Err(error())),
            };
            on_fetched(state, fetched, ctx);
        }
    }
}

fn on_cached(
    state: &mut RivensState,
    backend: &Arc<dyn InventoryBackend>,
    cached: Cached,
    ctx: &mut Ctx<'_>,
) {
    let source = cached.source();
    state.running.remove(&source);
    let now = backend.riven_data().map_or(0, RivenData::now_unix);
    // A fetch that already finished is newer than the cache read that started before it.
    if let Some(attempt) = cached.attempt {
        state.attempts.entry(source).or_insert(attempt.at_unix);
        if attempt.failed {
            state.set_error(source, "Last refresh failed".to_owned());
        }
    }
    match cached.value {
        CachedValue::Export(Some(stamped)) if state.export.data.is_none() => {
            let error = state.export.error.take();
            state.export.install(stamped);
            state.export.error = error;
        }
        CachedValue::Sheet(Some(stamped)) if state.sheet.data.is_none() => {
            let error = state.sheet.error.take();
            state.sheet.install(stamped);
            state.sheet.error = error;
        }
        _ => {}
    }
    let stale = match source {
        Source::Export => state.export.stale(now),
        Source::Sheet => state.sheet.stale(now),
    };
    // A refresh asked for while the cache was being read joined that read and waits for a fetch.
    let requested = state
        .requests
        .iter()
        .any(|request| request.pending.contains(&source));
    if backend
        .riven_data()
        .is_some_and(RivenData::network_available)
        && (stale || requested)
        && start_fetch(state, backend, source, now, ctx).is_err()
    {
        state.set_error(source, "could not start a worker".to_owned());
    }
    update_health(state, ctx);
}

fn on_fetched(state: &mut RivensState, fetched: Fetched, ctx: &mut Ctx<'_>) {
    let source = fetched.source();
    state.running.remove(&source);
    state.fetching.remove(&source);
    let failure = match fetched {
        Fetched::Export(Ok(stamped)) => {
            state.export.install(stamped);
            None
        }
        Fetched::Sheet(Ok(stamped)) => {
            state.sheet.install(stamped);
            None
        }
        Fetched::Export(Err(error)) | Fetched::Sheet(Err(error)) => Some(error),
    };
    if failure.is_none() {
        state.refreshed.insert(source);
    } else {
        state.refreshed.remove(&source);
    }
    if let Some(error) = &failure {
        tracing::warn!(source = source.noun(), %error, "riven data refresh failed");
        state.set_error(source, error.to_string());
    }
    update_health(state, ctx);

    let mut finished = Vec::new();
    state.requests.retain_mut(|request| {
        if !request.pending.remove(&source) {
            return true;
        }
        if let Some(error) = &failure {
            request.failures.insert(source, error.clone());
        }
        if request.pending.is_empty() {
            finished.push((request.intent, std::mem::take(&mut request.failures)));
            false
        } else {
            true
        }
    });
    for (intent, failures) in finished {
        ctx.complete(intent, failed(failures));
    }
}

fn health_of<T>(held: &Held<T>, running: bool, source: Source) -> BackendHealth {
    let noun = source.noun();
    let stamp = held.fetched_unix;
    let health = match (&held.data, &held.error) {
        (Some(_), None) => BackendHealth::new(HealthState::Ready, format!("Current {noun} loaded")),
        (Some(_), Some(error)) => BackendHealth::new(
            HealthState::Degraded,
            format!("Using cached {noun}: {error}"),
        ),
        (None, Some(error)) => {
            BackendHealth::new(HealthState::Failed, format!("No {noun}: {error}"))
        }
        (None, None) if running => {
            BackendHealth::new(HealthState::Idle, format!("Loading the {noun}"))
        }
        (None, None) => BackendHealth::new(HealthState::Idle, format!("No {noun} yet")),
    };
    health.with_last_success(stamp)
}

fn update_health(state: &RivensState, ctx: &mut Ctx<'_>) {
    let export = health_of(
        &state.export,
        state.running.contains(&Source::Export),
        Source::Export,
    );
    let sheet = health_of(
        &state.sheet,
        state.running.contains(&Source::Sheet),
        Source::Sheet,
    );
    ctx.update_health(|health| {
        health.riven_export = export;
        health.riven_sheet = sheet;
    });
}

#[cfg(test)]
mod tests {
    use super::super::{DATA_MAX_AGE, Stamped};
    use super::*;

    #[test]
    fn health_reads_from_what_is_held() {
        let mut held: Held<()> = Held::default();
        let state = |held: &Held<()>, running| health_of(held, running, Source::Sheet).state;
        assert_eq!(state(&held, true), HealthState::Idle);
        held.error = Some("down".into());
        assert_eq!(state(&held, false), HealthState::Failed);
        held.install(Stamped {
            data: Arc::new(()),
            fetched_unix: 5,
            export_modified_unix: [None; 2],
        });
        assert_eq!(state(&held, false), HealthState::Ready);
        held.error = Some("down".into());
        assert_eq!(state(&held, false), HealthState::Degraded);
        assert_eq!(health_of(&held, false, Source::Sheet).last_success, Some(5));
    }

    #[test]
    fn staleness_is_seven_days() {
        let mut held: Held<()> = Held::default();
        assert!(held.stale(0));
        held.install(Stamped {
            data: Arc::new(()),
            fetched_unix: 1_000,
            export_modified_unix: [None; 2],
        });
        assert!(!held.stale(1_000 + DATA_MAX_AGE - 1));
        assert!(held.stale(1_000 + DATA_MAX_AGE));
        assert!(!held.stale(0), "a clock before the stamp is not stale");
    }
}
