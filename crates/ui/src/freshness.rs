use runtime::collection::{
    CATALOG_MAX_AGE, DatasetFreshness, bulk_prices_are_stale, relic_catalog_is_stale,
};
use runtime::rivens::{DATA_MAX_AGE, DataStatus};
use runtime::{HealthState, Slices};
use warframe_acquisition::civil_date;

use super::{Tone, stat};
use crate::{DiagnosticsDataset, Stat};

fn timestamp(value: Option<u64>) -> String {
    value.map_or_else(
        || "unknown".to_owned(),
        |unix| {
            let date = civil_date(unix);
            let day_seconds = unix % 86_400;
            format!(
                "{date} {:02}:{:02}:{:02} UTC",
                day_seconds / 3600,
                day_seconds / 60 % 60,
                day_seconds % 60
            )
        },
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    Fresh,
    Stale,
    Unavailable,
    Failed,
    Refreshing,
    RetainedFailure,
}

impl Status {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fresh => "Fresh",
            Self::Stale => "Stale",
            Self::Unavailable => "Unavailable",
            Self::Failed => "Failed",
            Self::Refreshing => "Refreshing",
            Self::RetainedFailure => "Failed · cached",
        }
    }
}

fn classify(data: &DatasetFreshness, stale: bool) -> Status {
    if data.refreshing {
        Status::Refreshing
    } else if !data.available && data.failed {
        Status::Failed
    } else if !data.available {
        Status::Unavailable
    } else if data.failed {
        Status::RetainedFailure
    } else if stale {
        Status::Stale
    } else {
        Status::Fresh
    }
}

fn diagnostic_status(status: Status, refreshed: bool) -> &'static str {
    match status {
        Status::Refreshing => "Refreshing",
        Status::Failed => "Unavailable · refresh failed",
        Status::Unavailable => "Unavailable",
        Status::RetainedFailure => "Retained data · refresh failed",
        Status::Stale => "Stale cache",
        Status::Fresh if refreshed => "Refreshed",
        Status::Fresh => "Fresh cache",
    }
}

fn riven(status: &DataStatus) -> DatasetFreshness {
    DatasetFreshness {
        available: status.fetched_unix.is_some(),
        attempt_unix: status.attempt_unix,
        success_unix: status.fetched_unix,
        refreshing: status.refreshing,
        failed: status.error.is_some(),
        failure_reason: status.error.clone(),
        refreshed: status.refreshed,
        coverage: None,
    }
}

fn stale(stamp: Option<u64>, max_age: u64, now: u64) -> bool {
    stamp.is_none_or(|stamp| now.saturating_sub(stamp) >= max_age)
}

pub(crate) fn worldstate_stale(stamp: Option<u64>, now: u64) -> bool {
    stale(stamp, 120, now)
}

struct Dataset {
    name: &'static str,
    source: &'static str,
    coverage_label: &'static str,
    data: DatasetFreshness,
    stale: bool,
}

fn datasets(slices: &Slices, now: u64) -> [Dataset; 6] {
    let collection = &slices.collection;
    let catalog = collection.catalog_freshness.clone();
    let relics = collection.relic_freshness.clone();
    let legacy_relics = relics.coverage.as_deref() == Some("2026-07-24");
    let prices = collection.prices_freshness.clone();
    let mut export = riven(&slices.rivens.export);
    let [upgrades, weapons] = slices.rivens.export.export_modified_unix;
    if upgrades.is_some() || weapons.is_some() {
        export.coverage = Some(format!(
            "upgrades {}, weapons {}",
            timestamp(upgrades),
            timestamp(weapons)
        ));
    }
    let sheet = riven(&slices.rivens.sheet);
    let world = &slices.worldstate;
    let seconds = |value: Option<i64>| {
        value
            .and_then(|ms| u64::try_from(ms).ok())
            .map(|ms| ms / 1000)
    };
    let worldstate = DatasetFreshness {
        available: world.state.is_some(),
        attempt_unix: seconds(world.status.last_attempt_ms),
        success_unix: seconds(world.status.last_success_ms),
        refreshing: world.status.refreshing,
        failed: world.status.last_error.is_some(),
        failure_reason: world.status.last_error.clone(),
        refreshed: world.status.refreshed,
        coverage: world
            .state
            .as_ref()
            .and_then(|state| u64::try_from(state.time_s).ok())
            .filter(|time| *time > 0)
            .map(|time| timestamp(Some(time))),
    };
    [
        Dataset {
            name: "ITEM CATALOGUE",
            source: "DE Public Export and WFCD items",
            coverage_label: "upstream date",
            stale: stale(catalog.success_unix, CATALOG_MAX_AGE, now),
            data: catalog,
        },
        Dataset {
            name: "RELICS",
            source: if legacy_relics {
                "WFCD relics"
            } else {
                "DE Public Export and WFCD relics"
            },
            coverage_label: if legacy_relics {
                "pinned snapshot"
            } else {
                "source"
            },
            stale: relic_catalog_is_stale(relics.success_unix, now),
            data: relics,
        },
        Dataset {
            name: "BULK PLATINUM",
            source: "relics.run warframe.market dump",
            coverage_label: "dump coverage",
            stale: bulk_prices_are_stale(prices.success_unix, now),
            data: prices,
        },
        Dataset {
            name: "RIVEN EXPORT",
            source: "DE Public Export",
            coverage_label: "upstream modified",
            stale: stale(export.success_unix, DATA_MAX_AGE, now),
            data: export,
        },
        Dataset {
            name: "RIVEN SHEET",
            source: "44bananas community sheet",
            coverage_label: "upstream date",
            stale: stale(sheet.success_unix, DATA_MAX_AGE, now),
            data: sheet,
        },
        Dataset {
            name: "WORLDSTATE",
            source: "DE worldState.php",
            coverage_label: "payload time",
            stale: worldstate_stale(seconds(world.fetched_at_ms), now),
            data: worldstate,
        },
    ]
}

pub(crate) struct HeaderDataset {
    pub status: Status,
    pub source: &'static str,
    pub success_unix: Option<u64>,
    pub coverage: String,
    pub available: bool,
    pub failed: bool,
    pub stale: bool,
    pub refreshing: bool,
}

pub(crate) fn header_datasets(slices: &Slices, now: u64) -> [HeaderDataset; 6] {
    datasets(slices, now).map(|dataset| HeaderDataset {
        status: classify(&dataset.data, dataset.stale),
        source: dataset.source,
        success_unix: dataset.data.success_unix,
        coverage: match (dataset.name, dataset.data.coverage.as_deref()) {
            ("BULK PLATINUM", Some(date)) => format!("Prices cover {date}"),
            ("BULK PLATINUM", None) if dataset.data.available => "Price coverage unknown".into(),
            ("ITEM CATALOGUE" | "RELICS", Some(date))
                if dataset.coverage_label == "pinned snapshot" =>
            {
                format!("Snapshot {date}")
            }
            ("ITEM CATALOGUE" | "RELICS", Some(date))
                if date.len() == 10 && date.as_bytes().get(4) == Some(&b'-') =>
            {
                format!("Source {date}")
            }
            ("ITEM CATALOGUE" | "RELICS", Some(_)) => String::new(),
            ("RELICS", None) if dataset.data.available => "Source coverage unknown".into(),
            ("RIVEN EXPORT", Some(_)) => {
                let [upgrades, weapons] = slices.rivens.export.export_modified_unix;
                let date =
                    |stamp: Option<u64>| stamp.map_or_else(|| "unknown".to_owned(), civil_date);
                format!("Upgrades {}, weapons {}", date(upgrades), date(weapons))
            }
            ("RIVEN EXPORT", None) if dataset.data.available => "Export dates unknown".into(),
            ("WORLDSTATE", Some(coverage)) => format!("Payload {coverage}"),
            ("WORLDSTATE", None) if dataset.data.available => "Payload time unknown".into(),
            (_, Some(coverage)) => format!("{} {coverage}", dataset.coverage_label),
            _ => String::new(),
        },
        available: dataset.data.available,
        failed: dataset.data.failed,
        stale: dataset.stale,
        refreshing: dataset.data.refreshing,
    })
}

/// Report a failed refresh and stale usable data without treating missing evidence as failure.
pub(super) fn issues(slices: &Slices, now: u64) -> Vec<(HealthState, Stat)> {
    datasets(slices, now)
        .into_iter()
        .filter_map(|dataset| {
            let data = &dataset.data;
            let (state, status, tone) = if data.refreshing && data.failed {
                (
                    HealthState::Degraded,
                    if data.available {
                        "Refreshing · previous failure · using retained data"
                    } else {
                        "Refreshing · previous failure · unavailable"
                    },
                    Tone::Gold,
                )
            } else if data.refreshing {
                return None;
            } else if data.failed {
                (
                    HealthState::Failed,
                    if data.available {
                        "Refresh failed · using retained data"
                    } else {
                        "Refresh failed · unavailable"
                    },
                    Tone::Oxblood,
                )
            } else if data.available && dataset.stale {
                (
                    HealthState::Degraded,
                    "Stale data · using retained data",
                    Tone::Gold,
                )
            } else {
                return None;
            };
            let reason = data
                .failure_reason
                .as_deref()
                .filter(|_| data.failed)
                .filter(|reason| !reason.is_empty())
                .filter(|reason| {
                    !matches!(
                        *reason,
                        "Catalogue refresh failed"
                            | "Catalogue refresh failed; retaining cached data"
                            | "Relic refresh failed; retaining cached data"
                    )
                });
            let value = match reason {
                Some(reason) => format!("{status}: {reason}"),
                None => status.to_owned(),
            };
            Some((state, stat(dataset.name, value, tone)))
        })
        .collect()
}

pub(super) fn rows(slices: &Slices, now: u64) -> Vec<(Stat, DiagnosticsDataset)> {
    let datasets = datasets(slices, now);

    datasets
        .into_iter()
        .map(|dataset| {
            let data = &dataset.data;
            let status = diagnostic_status(classify(data, dataset.stale), data.refreshed);
            let coverage = format!(
                "{} {}",
                dataset.coverage_label,
                data.coverage.as_deref().unwrap_or("unknown")
            );
            let checked = format!(
                "attempt {} · success {}",
                timestamp(data.attempt_unix),
                timestamp(data.success_unix)
            );
            let row = stat(
                dataset.name,
                format!(
                    "{status} · {} · last attempt {} · last success {} · {coverage}",
                    dataset.source,
                    timestamp(data.attempt_unix),
                    timestamp(data.success_unix)
                ),
                if data.failed || !data.available || dataset.stale {
                    Tone::Dim
                } else {
                    Tone::Plain
                },
            );
            let metadata = DiagnosticsDataset {
                status: status.into(),
                source: dataset.source.into(),
                coverage: coverage.into(),
                checked: checked.into(),
            };
            (row, metadata)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::worldstate::data::Worldstate;
    use std::sync::Arc;

    #[test]
    fn indicator_tracks_cache_age_and_refresh_outcomes() {
        let mut slices = Slices::default();
        let catalog = &mut Arc::make_mut(&mut slices.collection).catalog_freshness;
        catalog.available = true;
        catalog.success_unix = Some(100);

        assert_eq!(
            header_datasets(&slices, 100 + CATALOG_MAX_AGE - 1)[0].status,
            Status::Fresh
        );
        assert_eq!(
            header_datasets(&slices, 100 + CATALOG_MAX_AGE)[0].status,
            Status::Stale
        );

        let catalog = &mut Arc::make_mut(&mut slices.collection).catalog_freshness;
        catalog.failed = true;
        assert_eq!(
            header_datasets(&slices, 101)[0].status,
            Status::RetainedFailure
        );

        let catalog = &mut Arc::make_mut(&mut slices.collection).catalog_freshness;
        catalog.available = false;
        assert_eq!(header_datasets(&slices, 101)[0].status, Status::Failed);

        let catalog = &mut Arc::make_mut(&mut slices.collection).catalog_freshness;
        catalog.refreshing = true;
        assert_eq!(header_datasets(&slices, 101)[0].status, Status::Refreshing);

        let catalog = &mut Arc::make_mut(&mut slices.collection).catalog_freshness;
        catalog.refreshing = false;
        catalog.failed = false;
        assert_eq!(header_datasets(&slices, 101)[0].status, Status::Unavailable);
    }

    #[test]
    fn relic_status_stays_fresh_through_24_hours() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.collection).relic_freshness = DatasetFreshness {
            available: true,
            success_unix: Some(100),
            ..Default::default()
        };
        assert_eq!(
            header_datasets(&slices, 100 + 24 * 3600)[1].status,
            Status::Fresh
        );
        assert_eq!(rows(&slices, 100 + 24 * 3600)[1].1.status, "Fresh cache");
        assert_eq!(
            header_datasets(&slices, 101 + 24 * 3600)[1].status,
            Status::Stale
        );
        assert_eq!(rows(&slices, 101 + 24 * 3600)[1].1.status, "Stale cache");
    }

    #[test]
    fn diagnostic_issues_do_not_repeat_generic_failure_reasons() {
        let mut slices = Slices::default();
        let data = &mut Arc::make_mut(&mut slices.collection).relic_freshness;
        data.available = true;
        data.failed = true;
        data.failure_reason = Some("Relic refresh failed; retaining cached data".into());
        let issue = issues(&slices, 0)
            .into_iter()
            .find(|(_, row)| row.label == "RELICS")
            .unwrap()
            .1;
        assert_eq!(issue.value, "Refresh failed · using retained data");
        Arc::make_mut(&mut slices.collection)
            .relic_freshness
            .failure_reason = Some("Connection refused".into());
        let issue = issues(&slices, 0)
            .into_iter()
            .find(|(_, row)| row.label == "RELICS")
            .unwrap()
            .1;
        assert!(issue.value.contains("Connection refused"));
    }

    #[test]
    fn header_hides_revisions_but_diagnostics_keeps_them_and_dates() {
        let mut slices = Slices::default();
        let collection = Arc::make_mut(&mut slices.collection);
        collection.catalog_freshness.coverage = Some("revision abc123".into());
        collection.relic_freshness.coverage = Some("revision def456".into());
        let header = header_datasets(&slices, 0);
        assert!(header[0].coverage.is_empty());
        assert!(header[1].coverage.is_empty());
        let details = rows(&slices, 0);
        assert!(details[0].1.coverage.contains("abc123"));
        assert!(details[1].1.coverage.contains("def456"));
        Arc::make_mut(&mut slices.collection)
            .catalog_freshness
            .coverage = Some("2026-12-14".into());
        assert!(
            header_datasets(&slices, 0)[0]
                .coverage
                .contains("2026-12-14")
        );
    }

    #[test]
    fn bulk_price_diagnostics_show_fetch_freshness_and_dump_date() {
        let mut slices = Slices::default();
        let fetched = 1_000_000;
        Arc::make_mut(&mut slices.collection).prices_freshness = DatasetFreshness {
            available: true,
            attempt_unix: Some(fetched),
            success_unix: Some(fetched),
            coverage: Some("1970-01-01".into()),
            ..Default::default()
        };
        let recent = fetched + 7 * 60;
        let recent_rows = rows(&slices, recent);
        let (_, prices) = &recent_rows[2];
        assert_eq!(prices.status, "Fresh cache");
        assert_eq!(prices.coverage, "dump coverage 1970-01-01");
        assert_eq!(rows(&slices, fetched + 86_400)[2].1.status, "Stale cache");

        let prices = &mut Arc::make_mut(&mut slices.collection).prices_freshness;
        prices.attempt_unix = Some(recent);
        prices.failed = true;
        let failed_rows = rows(&slices, recent);
        let (row, prices) = &failed_rows[2];
        assert_eq!(prices.status, "Retained data · refresh failed");
        assert!(
            row.value
                .contains(&format!("last success {}", timestamp(Some(fetched))))
        );
    }

    #[test]
    fn dataset_rows_display_independent_timestamps_and_failures() {
        let mut slices = Slices::default();
        let collection = Arc::make_mut(&mut slices.collection);
        collection.catalog_freshness = DatasetFreshness {
            available: true,
            attempt_unix: Some(200),
            success_unix: Some(100),
            failed: true,
            ..Default::default()
        };
        collection.relic_freshness = DatasetFreshness {
            available: true,
            success_unix: Some(50),
            coverage: Some("2026-07-24".into()),
            ..Default::default()
        };
        collection.prices_freshness = DatasetFreshness {
            available: true,
            success_unix: None,
            coverage: Some("1970-01-01".into()),
            ..Default::default()
        };
        let rivens = Arc::make_mut(&mut slices.rivens);
        rivens.export.fetched_unix = Some(80);
        rivens.export.attempt_unix = Some(200);
        rivens.export.refreshing = true;
        rivens.export.export_modified_unix = [Some(90), None];
        let world = Arc::make_mut(&mut slices.worldstate);
        world.state = Some(Arc::new(Worldstate {
            time_s: 123,
            ..Default::default()
        }));
        world.status.last_success_ms = Some(150_000);
        world.status.last_attempt_ms = Some(200_000);
        world.status.last_error = Some("down".into());
        let rows: Vec<_> = rows(&slices, 200).into_iter().map(|(row, _)| row).collect();
        assert_eq!(rows.len(), 6);
        assert!(rows[0].value.contains("refresh failed"));
        assert!(rows[0].value.contains("00:03:20 UTC"));
        assert!(rows[0].value.contains("00:01:40 UTC"));
        assert!(rows[1].value.contains("pinned snapshot 2026-07-24"));
        assert!(rows[2].value.contains("last success unknown"));
        assert!(rows[3].value.contains("Refreshing"));
        assert!(
            rows[3]
                .value
                .contains("upstream modified upgrades 1970-01-01 00:01:30 UTC, weapons unknown")
        );
        assert!(rows[4].value.contains("Unavailable"));
        assert!(
            rows[5]
                .value
                .contains("payload time 1970-01-01 00:02:03 UTC")
        );
        assert!(rows[5].value.contains("refresh failed"));
    }
}
