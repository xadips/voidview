//! Freshness and automatic retry policy for public item datasets.

use super::{CATALOG_MAX_AGE, CollectionState, ItemDataState, ItemKind, RELIC_CATALOG_MAX_AGE};
use warframe_acquisition::dump_is_current;

/// Whether a catalogue fetch time has passed the refresh age or is unknown.
pub fn catalog_is_stale(stamp: Option<u64>, now: u64) -> bool {
    older(stamp, now, CATALOG_MAX_AGE)
}

/// Whether a relic catalogue fetch is unknown or more than 24 hours old.
pub fn relic_catalog_is_stale(stamp: Option<u64>, now: u64) -> bool {
    stamp.is_none_or(|at| now.saturating_sub(at) > RELIC_CATALOG_MAX_AGE)
}

/// Historical price dumps are published daily. Coverage dates describe the source data;
/// the last successful fetch determines freshness.
pub fn bulk_prices_are_stale(stamp: Option<u64>, now: u64) -> bool {
    const DAILY: u64 = 24 * 60 * 60;
    older(stamp, now, DAILY)
}

/// Whether `stamp` is unknown or at least `max` seconds before `now`.
fn older(stamp: Option<u64>, now: u64, max: u64) -> bool {
    stamp.is_none_or(|at| now.saturating_sub(at) >= max)
}

pub(super) fn is_stale(state: &CollectionState, kind: ItemKind, now: u64) -> bool {
    match kind {
        ItemKind::Catalog => {
            state.items.failures.get(&kind).copied().unwrap_or(0) > 0
                || catalog_is_stale(state.items.catalog_stamp, now)
        }
        ItemKind::Relics => state.items.relics.as_ref().is_none_or(|read| {
            read.requires_refresh || relic_catalog_is_stale(Some(read.fetched_unix), now)
        }),
        ItemKind::Recipes => older(
            state.items.recipes.as_ref().map(|r| r.fetched_unix),
            now,
            CATALOG_MAX_AGE,
        ),
        ItemKind::Prices => state.items.prices.as_ref().is_none_or(|table| {
            const LATE_DUMP_RETRY: u64 = 6 * 60 * 60;
            let success = table.fetched_unix();
            let attempt = state.items.attempts.get(&kind).copied();
            if table.needs_exact_refresh() {
                let failed_upgrade =
                    attempt.filter(|at| state.items.dump_error.is_some() && Some(*at) >= success);
                return older(failed_upgrade, now, LATE_DUMP_RETRY);
            }
            if dump_is_current(table.dump_date(), now) {
                return bulk_prices_are_stale(success, now);
            }
            older(success.max(attempt), now, LATE_DUMP_RETRY)
        }),
    }
}

// Minimum delay before automatically retrying a failed public dataset.
const ITEM_DATA_RETRY_SECS: u64 = 3600;

impl ItemDataState {
    pub(super) fn record_result(&mut self, kind: ItemKind, failed: bool) {
        if failed {
            let count = self.failures.entry(kind).or_default();
            *count = count.saturating_add(1);
        } else {
            self.failures.remove(&kind);
        }
    }

    pub(super) fn retry_due(&self, kind: ItemKind, now: u64) -> bool {
        let count = self.failures.get(&kind).copied().unwrap_or(0);
        count == 0
            || older(
                self.attempts.get(&kind).copied(),
                now,
                if count >= 3 {
                    CATALOG_MAX_AGE
                } else {
                    ITEM_DATA_RETRY_SECS
                },
            )
    }
}

#[cfg(test)]
mod refresh_policy_tests {
    use super::*;

    #[test]
    fn partial_catalog_remains_stale_until_retry_succeeds() {
        let mut state = CollectionState::default();
        let kind = ItemKind::Catalog;
        state.items.catalog_stamp = Some(100);
        assert!(!is_stale(&state, kind, 100));
        state.items.attempts.insert(kind, 100);
        state.items.record_result(kind, true);
        assert!(is_stale(&state, kind, 100));
        assert!(!state.items.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS - 1));
        assert!(state.items.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS));
        state.items.record_result(kind, false);
        assert!(!is_stale(&state, kind, 100 + ITEM_DATA_RETRY_SECS));
    }

    #[test]
    fn catalog_and_recipes_age_at_twelve_hours() {
        assert!(!catalog_is_stale(Some(100), 100 + 12 * 3600 - 1));
        assert!(catalog_is_stale(Some(100), 100 + 12 * 3600));
        assert!(catalog_is_stale(None, 100));
    }

    #[test]
    fn failures_are_throttled_per_kind_then_back_off_and_success_resets() {
        let mut state = ItemDataState::default();
        let kind = ItemKind::Catalog;
        state.attempts.insert(kind, 100);
        state.record_result(kind, true);
        assert!(!state.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS - 1));
        assert!(state.retry_due(kind, 100 + ITEM_DATA_RETRY_SECS));
        assert!(state.retry_due(ItemKind::Recipes, 100));
        state.record_result(kind, true);
        state.record_result(kind, true);
        assert!(!state.retry_due(kind, 100 + CATALOG_MAX_AGE - 1));
        assert!(state.retry_due(kind, 100 + CATALOG_MAX_AGE));
        state.record_result(kind, false);
        assert!(state.retry_due(kind, 100));
    }
}
