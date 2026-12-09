use super::{ItemDataState, ItemKind, Via};

/// Backend marker for a persisted failed attempt with no original reason.
pub const PERSISTED_FAILURE: &str = "Last refresh failed";

/// Freshness of one independent public dataset. Timestamps are Unix seconds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DatasetFreshness {
    pub available: bool,
    pub attempt_unix: Option<u64>,
    pub success_unix: Option<u64>,
    pub refreshing: bool,
    pub failed: bool,
    /// In-memory failure reason, absent when only a persisted failure flag is known.
    pub failure_reason: Option<String>,
    pub refreshed: bool,
    pub coverage: Option<String>,
}

/// Persisted outcome of an actual upstream attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DatasetAttempt {
    pub at_unix: u64,
    pub failed: bool,
}

impl ItemDataState {
    pub(in crate::collection) fn freshness(
        &self,
        kind: ItemKind,
        catalog_available: bool,
    ) -> DatasetFreshness {
        let (available, success_unix, failed, coverage) = match kind {
            ItemKind::Catalog => (
                catalog_available,
                self.catalog_stamp,
                self.catalog_error.is_some(),
                self.catalog_coverage.clone(),
            ),
            ItemKind::Relics => (
                self.relics.is_some(),
                self.relics.as_ref().map(|read| read.fetched_unix),
                self.relics_error.is_some(),
                self.relics
                    .as_ref()
                    .and_then(|read| read.snapshot_date.clone()),
            ),
            ItemKind::Recipes => (
                self.recipes.is_some(),
                self.recipes.as_ref().map(|read| read.fetched_unix),
                self.recipes_error.is_some(),
                self.recipes.as_ref().map(|read| read.manifest.clone()),
            ),
            ItemKind::Prices => (
                self.prices.is_some(),
                self.prices.as_ref().and_then(|table| table.fetched_unix()),
                self.dump_error.is_some(),
                self.prices
                    .as_ref()
                    .map(|table| table.dump_date().to_owned())
                    .filter(|date| !date.is_empty()),
            ),
        };
        let error = self.error(kind);
        DatasetFreshness {
            available,
            attempt_unix: self.attempts.get(&kind).copied(),
            success_unix,
            refreshing: self.fetching.contains(&kind)
                || (kind == ItemKind::Catalog && self.inventory_catalog_refreshing),
            failed,
            failure_reason: error
                .as_ref()
                .filter(|reason| reason.as_str() != PERSISTED_FAILURE)
                .cloned(),
            refreshed: self.refreshed.contains(&kind),
            coverage,
        }
    }

    fn error(&self, kind: ItemKind) -> &Option<String> {
        match kind {
            ItemKind::Catalog => &self.catalog_error,
            ItemKind::Relics => &self.relics_error,
            ItemKind::Recipes => &self.recipes_error,
            ItemKind::Prices => &self.dump_error,
        }
    }

    pub(in crate::collection) fn error_mut(&mut self, kind: ItemKind) -> &mut Option<String> {
        match kind {
            ItemKind::Catalog => &mut self.catalog_error,
            ItemKind::Relics => &mut self.relics_error,
            ItemKind::Recipes => &mut self.recipes_error,
            ItemKind::Prices => &mut self.dump_error,
        }
    }

    pub(in crate::collection) fn relics_failed(&self) -> bool {
        self.relics_error.is_some()
    }

    pub(in crate::collection) fn catalog_loading(&self) -> bool {
        self.running.contains(&ItemKind::Catalog)
    }

    pub(in crate::collection) fn catalog_via(&self) -> Option<Via> {
        self.catalog_via
    }

    pub(in crate::collection) fn catalog_stamp(&self) -> Option<u64> {
        self.catalog_stamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_retains_in_memory_reasons_but_not_persisted_placeholder() {
        let state = ItemDataState {
            catalog_error: Some("catalogue connection refused".into()),
            relics_error: Some("relic parse failed".into()),
            dump_error: Some("dump unavailable".into()),
            recipes_error: Some(PERSISTED_FAILURE.into()),
            ..Default::default()
        };
        for (kind, reason) in [
            (ItemKind::Catalog, "catalogue connection refused"),
            (ItemKind::Relics, "relic parse failed"),
            (ItemKind::Prices, "dump unavailable"),
        ] {
            let freshness = state.freshness(kind, true);
            assert!(freshness.failed);
            assert_eq!(freshness.failure_reason.as_deref(), Some(reason));
        }
        let persisted = state.freshness(ItemKind::Recipes, false);
        assert!(persisted.failed);
        assert_eq!(persisted.failure_reason, None);
    }
}
