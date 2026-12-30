use runtime::{SliceId, Slices, access::AccessMode, collection::RefreshState};
use slint::{ModelRc, VecModel};

use super::State;
use crate::view::freshness::Status;
use crate::{FreshnessIndicator, FreshnessTone, MainWindow};

#[derive(Clone, PartialEq)]
pub(super) struct HeaderModel {
    rows: Vec<FreshnessIndicator>,
    overall: &'static str,
    tone: FreshnessTone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InventoryStatus {
    Live,
    Saved,
    Stale,
    Unavailable,
    Refreshing,
    Failed,
    RetainedFailure,
}

pub(super) fn inventory_updating(slices: &Slices) -> bool {
    slices.collection.inventory == runtime::collection::RefreshState::Running
        || (slices.setup.mode == runtime::AccessMode::Full
            && slices.data.profile.mode == runtime::data::ProfileMode::Verifying)
}

pub(super) fn inventory_display_state(slices: &Slices) -> runtime::collection::RefreshState {
    if inventory_updating(slices) {
        runtime::collection::RefreshState::Running
    } else {
        slices.collection.inventory
    }
}

const INVENTORY_MAX_AGE: u64 = 24 * 60 * 60;

fn inventory_status(slices: &Slices, now: u64) -> (InventoryStatus, Option<u64>, &'static str) {
    if slices.setup.mode != AccessMode::Full {
        return (InventoryStatus::Unavailable, None, "Full access required");
    }
    let collection = &slices.collection;
    let offline = slices.health.game_presence_observed && !slices.health.game_running;
    let scan = collection.snapshot_live
        || collection.mastery_helper_holdings.is_some()
        || collection.relic_holdings.is_some();
    let live = scan && !offline;
    let collection_time = collection
        .snapshot
        .as_ref()
        .and_then(|meta| u64::try_from(meta.observed_at().unix_seconds()).ok());
    let saved_collection = collection.snapshot.is_some()
        || collection.saved_relic_holdings.is_some()
        || collection.saved_mastery_helper_holdings.is_some()
        || (offline && scan);
    let (saved_time, saved_source) = if saved_collection {
        (collection_time, "Account snapshot")
    } else {
        let rivens = slices.rivens.inventory_saved_at;
        let selling = slices.selling.inventory_saved_at;
        if rivens >= selling && rivens.is_some() {
            (rivens, "Riven snapshot")
        } else {
            (selling, "Selling snapshot")
        }
    };
    let saved = saved_collection || saved_time.is_some();
    let status = match inventory_display_state(slices) {
        RefreshState::Running => InventoryStatus::Refreshing,
        RefreshState::Failed if saved || live => InventoryStatus::RetainedFailure,
        RefreshState::Failed => InventoryStatus::Failed,
        RefreshState::Idle if live => InventoryStatus::Live,
        RefreshState::Idle
            if saved_time.is_some_and(|at| now.saturating_sub(at) > INVENTORY_MAX_AGE) =>
        {
            InventoryStatus::Stale
        }
        RefreshState::Idle if saved => InventoryStatus::Saved,
        RefreshState::Idle => InventoryStatus::Unavailable,
    };
    if live {
        (status, collection_time, "Last scanned holdings")
    } else if saved {
        (status, saved_time, saved_source)
    } else {
        (status, None, "Last scanned holdings")
    }
}

fn relative_age(now: u64, stamp: Option<u64>) -> String {
    stamp.map_or_else(String::new, |at| {
        format!("{} ago", crate::view::age(now, at))
    })
}

fn inventory_indicator(slices: &Slices, now: u64) -> FreshnessIndicator {
    let (state, stamp, source) = inventory_status(slices, now);
    let (status, tone) = match state {
        InventoryStatus::Live => ("Live", FreshnessTone::Fresh),
        InventoryStatus::Saved => ("Saved", FreshnessTone::Saved),
        InventoryStatus::Stale => ("Stale snapshot", FreshnessTone::Stale),
        InventoryStatus::Unavailable => ("Unavailable", FreshnessTone::Unavailable),
        InventoryStatus::Refreshing => ("Refreshing", FreshnessTone::Refreshing),
        InventoryStatus::Failed => ("Failed", FreshnessTone::Failed),
        InventoryStatus::RetainedFailure => ("Failed · cached", FreshnessTone::RetainedFailure),
    };
    FreshnessIndicator {
        label: "Inventory".into(),
        status: status.into(),
        source: source.into(),
        coverage: "".into(),
        age: relative_age(now, stamp).into(),
        tone,
    }
}

fn overall(
    datasets: &[crate::view::freshness::HeaderDataset; 6],
    inventory: Option<FreshnessTone>,
) -> (&'static str, FreshnessTone) {
    if datasets.iter().any(|d| d.failed && !d.available) || inventory == Some(FreshnessTone::Failed)
    {
        ("Failed", FreshnessTone::Failed)
    } else if datasets
        .iter()
        .any(|d| d.available && (d.failed || d.stale))
        || inventory == Some(FreshnessTone::RetainedFailure)
    {
        ("Attention", FreshnessTone::Stale)
    } else if inventory == Some(FreshnessTone::Stale) {
        ("Stale", FreshnessTone::Stale)
    } else if inventory == Some(FreshnessTone::Saved) {
        ("Saved", FreshnessTone::Saved)
    } else if datasets.iter().all(|d| !d.available)
        && (datasets.iter().any(|d| d.refreshing) || inventory == Some(FreshnessTone::Refreshing))
    {
        ("Updating", FreshnessTone::Refreshing)
    } else if datasets.iter().all(|d| !d.available) {
        ("Unavailable", FreshnessTone::Unavailable)
    } else if datasets.iter().any(|d| !d.available) {
        ("Partial", FreshnessTone::Stale)
    } else if datasets.iter().any(|d| d.refreshing) || inventory == Some(FreshnessTone::Refreshing)
    {
        ("Updating", FreshnessTone::Refreshing)
    } else if inventory != Some(FreshnessTone::Fresh) {
        ("Public only", FreshnessTone::Unavailable)
    } else {
        ("Fresh", FreshnessTone::Fresh)
    }
}

fn tone(status: Status) -> FreshnessTone {
    match status {
        Status::Fresh => FreshnessTone::Fresh,
        Status::Stale => FreshnessTone::Stale,
        Status::Unavailable => FreshnessTone::Unavailable,
        Status::Failed => FreshnessTone::Failed,
        Status::Refreshing => FreshnessTone::Refreshing,
        Status::RetainedFailure => FreshnessTone::RetainedFailure,
    }
}

fn model(slices: &Slices, now: u64) -> HeaderModel {
    let datasets = crate::view::freshness::header_datasets(slices, now);
    let inventory = inventory_indicator(slices, now);
    let (overall, tone) = overall(
        &datasets,
        (slices.setup.mode == AccessMode::Full).then_some(inventory.tone),
    );
    let mut rows = vec![inventory];
    let labels = [
        "Items",
        "Relics",
        "Bulk prices",
        "Riven export",
        "Riven sheet",
        "Worldstate",
    ];
    rows.extend(
        labels
            .into_iter()
            .zip(datasets)
            .map(|(label, dataset)| FreshnessIndicator {
                label: label.into(),
                status: dataset.status.label().into(),
                source: dataset.source.into(),
                coverage: dataset.coverage.into(),
                age: relative_age(now, dataset.success_unix).into(),
                tone: self::tone(dataset.status),
            }),
    );
    rows[1..].sort_by_key(|row| match row.tone {
        FreshnessTone::Failed | FreshnessTone::RetainedFailure => 0,
        FreshnessTone::Stale => 1,
        FreshnessTone::Unavailable => 2,
        FreshnessTone::Refreshing => 3,
        FreshnessTone::Fresh | FreshnessTone::Saved => 4,
    });
    HeaderModel {
        rows,
        overall,
        tone,
    }
}

impl State {
    pub(super) fn refresh_freshness(
        &self,
        ui: &MainWindow,
        slices: &Slices,
        now: u64,
        first: bool,
        dirty: &[SliceId],
    ) {
        if !first
            && ![
                SliceId::Setup,
                SliceId::Collection,
                SliceId::Health,
                SliceId::Selling,
                SliceId::Rivens,
                SliceId::Worldstate,
            ]
            .iter()
            .any(|id| dirty.contains(id))
        {
            return;
        }
        let freshness = model(slices, now);
        if self.freshness_statuses.borrow().as_ref() == Some(&freshness) {
            return;
        }
        ui.set_freshness_indicators(ModelRc::new(VecModel::from(freshness.rows.clone())));
        ui.set_freshness_overall_status(freshness.overall.into());
        ui.set_freshness_overall_tone(freshness.tone);
        *self.freshness_statuses.borrow_mut() = Some(freshness);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn bulk_price_fetch_age_is_independent_of_coverage() {
        let mut slices = Slices::default();
        let prices = &mut Arc::make_mut(&mut slices.collection).prices_freshness;
        prices.available = true;
        prices.success_unix = Some(1_000_000);
        prices.coverage = Some("1970-01-01".into());

        let bulk = |slices: &Slices, now| {
            model(slices, now)
                .rows
                .into_iter()
                .find(|row| row.label == "Bulk prices")
                .unwrap()
        };
        let recent = 1_000_000 + 7 * 60;
        let header = bulk(&slices, recent);
        assert_eq!(header.status, "Fresh");
        assert_eq!(header.coverage, "Prices cover 1970-01-01");
        assert_eq!(header.age, "7m 00s ago");
        assert_eq!(bulk(&slices, 1_000_000 + 86_400).status, "Stale");

        let prices = &mut Arc::make_mut(&mut slices.collection).prices_freshness;
        prices.coverage = None;
        prices.failed = true;
        let retained = bulk(&slices, recent);
        assert_eq!(retained.coverage, "Price coverage unknown");
        assert_eq!(retained.status, "Failed · cached");

        let prices = &mut Arc::make_mut(&mut slices.collection).prices_freshness;
        prices.available = false;
        prices.success_unix = None;
        assert_eq!(bulk(&slices, recent).status, "Failed");
        Arc::make_mut(&mut slices.collection)
            .prices_freshness
            .failed = false;
        assert_eq!(bulk(&slices, recent).status, "Unavailable");
    }

    #[test]
    fn inventory_status_tracks_source_refresh_and_access() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
        assert_eq!(
            inventory_status(&slices, 200).0,
            InventoryStatus::Unavailable
        );
        Arc::make_mut(&mut slices.collection).snapshot_live = true;
        assert_eq!(inventory_status(&slices, 200).0, InventoryStatus::Live);
        let collection = Arc::make_mut(&mut slices.collection);
        collection.snapshot_live = false;
        collection.snapshot = runtime::collection::fake_session::inventory().meta;
        assert_eq!(inventory_status(&slices, 200).0, InventoryStatus::Saved);
        Arc::make_mut(&mut slices.collection).inventory = RefreshState::Running;
        assert_eq!(
            inventory_status(&slices, 200).0,
            InventoryStatus::Refreshing
        );
        Arc::make_mut(&mut slices.collection).inventory = RefreshState::Failed;
        assert_eq!(
            inventory_status(&slices, 200).0,
            InventoryStatus::RetainedFailure
        );
        Arc::make_mut(&mut slices.collection).snapshot = None;
        assert_eq!(inventory_status(&slices, 200).0, InventoryStatus::Failed);
        let rivens = Arc::make_mut(&mut slices.rivens);
        rivens.inventory = true;
        rivens.inventory_saved_at = Some(123);
        Arc::make_mut(&mut slices.collection).inventory = RefreshState::Idle;
        assert_eq!(inventory_status(&slices, 200).0, InventoryStatus::Saved);
        Arc::make_mut(&mut slices.collection).snapshot_live = true;
        assert_eq!(inventory_status(&slices, 200).0, InventoryStatus::Live);
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Companion;
        assert_eq!(
            inventory_status(&slices, 200).0,
            InventoryStatus::Unavailable
        );
    }

    #[test]
    fn offline_snapshot_age_uses_collection_capture_even_with_newer_subsets() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
        let collection = Arc::make_mut(&mut slices.collection);
        collection.snapshot = runtime::collection::fake_session::inventory().meta;
        collection.snapshot_live = true;
        let captured = u64::try_from(
            collection
                .snapshot
                .as_ref()
                .unwrap()
                .observed_at()
                .unix_seconds(),
        )
        .unwrap();
        let recent = captured + INVENTORY_MAX_AGE;
        Arc::make_mut(&mut slices.rivens).inventory_saved_at = Some(recent);
        Arc::make_mut(&mut slices.selling).inventory_saved_at = Some(recent);
        let health = Arc::make_mut(&mut slices.health);
        health.game_presence_observed = true;
        health.game_running = true;
        assert_eq!(model(&slices, captured).rows[0].status, "Live");

        Arc::make_mut(&mut slices.health).game_running = false;
        let saved = model(&slices, recent);
        assert_eq!(saved.overall, "Saved");
        assert_eq!(saved.tone, FreshnessTone::Saved);
        assert_eq!(saved.rows[0].age, "1d 00h ago");
        assert_eq!(saved.rows[0].source, "Account snapshot");
        let stale = model(&slices, recent + 1);
        assert_eq!(stale.overall, "Stale");
        assert_eq!(stale.rows[0].status, "Stale snapshot");

        // Runtime withdraws live scan evidence on game loss. Reopening alone cannot restore it.
        Arc::make_mut(&mut slices.collection).snapshot_live = false;
        Arc::make_mut(&mut slices.health).game_running = true;
        assert_eq!(model(&slices, recent).overall, "Saved");

        Arc::make_mut(&mut slices.collection).snapshot = None;
        let fallback = model(&slices, recent);
        assert_eq!(fallback.rows[0].source, "Riven snapshot");
        assert_eq!(fallback.rows[0].age, "0s ago");

        let collection = Arc::make_mut(&mut slices.collection);
        collection.saved_relic_holdings = Some(runtime::collection::RelicHoldings {
            rows: Arc::default(),
            absence_known: false,
        });
        let unknown = model(&slices, recent + INVENTORY_MAX_AGE + 1);
        assert_eq!(unknown.rows[0].status, "Saved");
        assert!(unknown.rows[0].age.is_empty());
    }

    #[test]
    fn fresh_public_sources_stay_fresh_when_only_saved_or_no_inventory_exists() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
        let health = Arc::make_mut(&mut slices.health);
        health.game_presence_observed = true;
        let now = 1_000_000;
        let collection = Arc::make_mut(&mut slices.collection);
        for data in [
            &mut collection.catalog_freshness,
            &mut collection.relic_freshness,
            &mut collection.prices_freshness,
        ] {
            data.available = true;
            data.success_unix = Some(now);
        }
        let rivens = Arc::make_mut(&mut slices.rivens);
        rivens.export.fetched_unix = Some(now);
        rivens.sheet.fetched_unix = Some(now);
        let world = Arc::make_mut(&mut slices.worldstate);
        world.state = Some(Arc::new(Default::default()));
        world.status.last_success_ms = Some(i64::try_from(now * 1000).unwrap());
        world.fetched_at_ms = world.status.last_success_ms;
        let public = model(&slices, now);
        assert_eq!(public.overall, "Public only");
        assert_eq!(public.rows[0].status, "Unavailable");
        assert!(
            public.rows[1..]
                .iter()
                .all(|row| row.tone == FreshnessTone::Fresh)
        );

        Arc::make_mut(&mut slices.selling).inventory_saved_at = Some(now - 10);
        let saved = model(&slices, now);
        assert_eq!(saved.overall, "Saved");
        assert_eq!(saved.rows[0].source, "Selling snapshot");
        assert!(
            saved.rows[1..]
                .iter()
                .all(|row| row.tone == FreshnessTone::Fresh)
        );

        Arc::make_mut(&mut slices.collection).inventory = RefreshState::Running;
        assert_eq!(model(&slices, now).overall, "Updating");
        Arc::make_mut(&mut slices.collection).inventory = RefreshState::Failed;
        assert_eq!(model(&slices, now).overall, "Attention");
        Arc::make_mut(&mut slices.selling).inventory_saved_at = None;
        assert_eq!(model(&slices, now).overall, "Failed");

        for mode in [AccessMode::Companion, AccessMode::Overlay] {
            Arc::make_mut(&mut slices.setup).mode = mode;
            Arc::make_mut(&mut slices.selling).inventory_saved_at = Some(now);
            let hidden = model(&slices, now);
            assert_eq!(hidden.overall, "Public only");
            assert_eq!(hidden.rows[0].source, "Full access required");
            assert!(hidden.rows[0].age.is_empty());
        }
    }

    #[test]
    fn public_problems_outrank_refresh_and_account_timestamps_stay_private() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.collection)
            .catalog_freshness
            .refreshing = true;
        assert_eq!(model(&slices, 200).overall, "Updating");
        let relics = &mut Arc::make_mut(&mut slices.collection).relic_freshness;
        relics.available = true;
        relics.success_unix = Some(100);
        relics.failed = true;
        assert_eq!(model(&slices, 200).overall, "Attention");
        let relics = &mut Arc::make_mut(&mut slices.collection).relic_freshness;
        relics.available = false;
        assert_eq!(model(&slices, 200).overall, "Failed");

        let collection = Arc::make_mut(&mut slices.collection);
        collection.snapshot = runtime::collection::fake_session::inventory().meta;
        let saved_at = u64::try_from(
            collection
                .snapshot
                .as_ref()
                .unwrap()
                .observed_at()
                .unix_seconds(),
        )
        .unwrap();
        let hidden = model(&slices, saved_at + 120);
        assert_eq!(hidden.rows[0].status, "Unavailable");
        assert!(hidden.rows[0].age.is_empty());
        assert_eq!(hidden.rows[0].source, "Full access required");
        Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
        let visible = model(&slices, saved_at + 120);
        assert_eq!(visible.rows[0].status, "Saved");
        assert_eq!(visible.rows[0].age, "2m 00s ago");
        assert_eq!(model(&slices, saved_at + 180).rows[0].age, "3m 00s ago");
    }
}
