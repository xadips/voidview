use runtime::collection::{CollectionSlice, MasteryHelperHoldings, RefreshState};

pub(crate) fn helper_holdings(collection: &CollectionSlice) -> Option<&MasteryHelperHoldings> {
    collection
        .saved_mastery_helper_holdings
        .as_ref()
        .or(collection.mastery_helper_holdings.as_ref())
}

pub(crate) fn checklist_available(collection: &CollectionSlice) -> bool {
    collection.checklist_verified
        || (collection.saved_mastery_helper_holdings.is_some() && collection.item_catalog_available)
}

fn saved_age(collection: &CollectionSlice, now: u64) -> String {
    collection
        .snapshot
        .as_ref()
        .and_then(|snapshot| u64::try_from(snapshot.observed_at().unix_seconds()).ok())
        .map_or_else(
            || "age unknown".to_owned(),
            |at| format!("captured {} ago", crate::view::age(now, at)),
        )
}

pub(crate) fn saved_notice(collection: &CollectionSlice, now: u64) -> String {
    let refresh = match collection.inventory {
        RefreshState::Failed => " · inventory refresh failed",
        RefreshState::Running => " · inventory refreshing",
        RefreshState::Idle => "",
    };
    format!(
        "Saved inventory · {}{refresh} · coverage may be partial",
        saved_age(collection, now)
    )
}

pub(super) fn source_qualifier(
    collection: &CollectionSlice,
    loading: bool,
) -> (&'static str, bool) {
    if loading
        || collection.saved_mastery_helper_holdings.is_none()
        || !collection.item_catalog_available
    {
        return ("", false);
    }
    match collection.inventory {
        RefreshState::Failed => ("Refresh failed · partial coverage", true),
        RefreshState::Running => ("Refreshing · partial coverage", false),
        RefreshState::Idle => ("Partial coverage", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_collection_status_retains_coverage_and_refresh_state_without_repeating_age() {
        let mut slice = CollectionSlice {
            item_catalog_available: true,
            saved_mastery_helper_holdings: Some(runtime::collection::MasteryHelperHoldings {
                rows: Default::default(),
                facts: Default::default(),
            }),
            ..Default::default()
        };
        for (state, expected, warning) in [
            (RefreshState::Idle, "Partial coverage", false),
            (
                RefreshState::Running,
                "Refreshing · partial coverage",
                false,
            ),
            (
                RefreshState::Failed,
                "Refresh failed · partial coverage",
                true,
            ),
        ] {
            slice.inventory = state;
            assert_eq!(source_qualifier(&slice, false), (expected, warning));
        }
        assert_eq!(source_qualifier(&slice, true), ("", false));
        slice.item_catalog_available = false;
        assert_eq!(source_qualifier(&slice, false), ("", false));
    }
}
