//! Independent catalogue outcomes produced by inventory acquisition.
use super::{
    CatalogObservation, CatalogRead, CollectionState, Ctx, DatasetAttempt, InventoryBackend,
    ItemData, ItemKind, Via, describe_error, next_catalog_attempt, now, update_health,
};
use crate::{BackendError, CancelToken};
use std::sync::Arc;
use warframe_acquisition::CatalogLoadSource;

pub(super) fn default_fetch<T: ItemData + ?Sized>(
    data: &T,
    now_unix: u64,
    cancel: &CancelToken,
    report: &dyn Fn(CatalogObservation),
) -> Result<CatalogRead, BackendError> {
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    if !data.network_available() {
        return data.fetch_catalog(now_unix, cancel);
    }
    let sequence = next_catalog_attempt();
    report(CatalogObservation::Started {
        at_unix: now_unix,
        sequence,
    });
    let result = data.fetch_catalog(now_unix, cancel);
    if matches!(result, Err(BackendError::Cancelled)) {
        report(CatalogObservation::Cancelled { sequence });
    } else {
        let failed = !result
            .as_ref()
            .is_ok_and(|read| read.source == CatalogLoadSource::Network && read.index.is_some());
        report(CatalogObservation::Finished {
            sequence,
            attempt: DatasetAttempt {
                at_unix: now_unix,
                failed,
            },
            read: result.as_ref().ok().cloned(),
            error: result.as_ref().err().map(describe_error),
        });
    }
    result
}

/// Applies the public catalogue part of an inventory acquisition without waiting for the game.
pub(crate) fn on_catalog_observation(
    state: &mut CollectionState,
    backend: &Arc<dyn InventoryBackend>,
    observation: CatalogObservation,
    ctx: &mut Ctx<'_>,
) {
    match observation {
        CatalogObservation::Started { at_unix, sequence } => {
            if sequence > state.items.catalog_attempt_sequence {
                state.items.inventory_catalog_refreshing = true;
                state.items.catalog_attempt_sequence = sequence;
                state.items.attempts.insert(ItemKind::Catalog, at_unix);
            }
        }
        CatalogObservation::Cancelled { sequence } => {
            if sequence == state.items.catalog_attempt_sequence {
                state.items.inventory_catalog_refreshing = false;
            }
        }
        CatalogObservation::Finished {
            sequence,
            attempt,
            read,
            error,
        } => {
            let newest = sequence >= state.items.catalog_attempt_sequence;
            if newest
                && let Some(CatalogRead {
                    index: Some(index),
                    source,
                    fetched_unix,
                    coverage,
                }) = read
                && state.items.catalog_stamp.is_none_or(|old| {
                    fetched_unix > old
                        || (newest && source == CatalogLoadSource::Network && fetched_unix == old)
                })
            {
                state.install_catalog(index, Some(fetched_unix), Via::from(source), coverage);
                state.describe();
            }
            if newest {
                state.items.inventory_catalog_refreshing = false;
                state.items.catalog_attempt_sequence = sequence;
                state
                    .items
                    .attempts
                    .insert(ItemKind::Catalog, attempt.at_unix);
                state.items.record_result(ItemKind::Catalog, attempt.failed);
                state.items.catalog_error = attempt
                    .failed
                    .then(|| error.unwrap_or_else(|| "Catalogue refresh failed".to_owned()));
                if attempt.failed {
                    state.items.refreshed.remove(&ItemKind::Catalog);
                } else {
                    state.items.refreshed.insert(ItemKind::Catalog);
                }
            }
        }
    }
    update_health(state, now(backend), ctx);
    state.publish(ctx);
}
