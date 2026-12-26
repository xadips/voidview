use super::{DataChart, DataSlice, axis_labels, field, model, number, plot, timestamp};
use std::collections::BTreeMap;

fn short_time(at: u64) -> String {
    i64::try_from(at)
        .ok()
        .and_then(|at| time::OffsetDateTime::from_unix_timestamp(at).ok())
        .map_or_else(
            || "Unknown time".into(),
            |d| {
                format!(
                    "{:02}-{:02} {:02}:{:02}",
                    u8::from(d.month()),
                    d.day(),
                    d.hour(),
                    d.minute()
                )
            },
        )
}
fn bucket_detail(start: u64, end: u64, value: i128) -> String {
    let end_label = if start / 86400 == end / 86400 {
        short_time(end)
            .rsplit_once(' ')
            .map_or_else(|| short_time(end), |(_, time)| time.to_owned())
    } else {
        short_time(end)
    };
    format!(
        "{} – {} UTC · {}",
        timestamp(start).replace(" UTC", ""),
        end_label,
        number(value)
    )
}

fn chart_title(index: usize) -> &'static str {
    [
        "Platinum",
        "Credits",
        "Endo",
        "Ducats",
        "Aya",
        "Vitus Essence",
        "Relics opened",
        "Trades",
    ][index]
}

fn observed_bounds(slice: &DataSlice, start: u64, now: u64, bucket: u64) -> (u64, u64) {
    let last = slice
        .balances
        .iter()
        .map(|sample| sample.at)
        .chain(slice.relics.iter().map(|relic| relic.at))
        .chain(slice.trades.iter().map(|trade| trade.at))
        .filter(|at| *at >= start && *at <= now)
        .max()
        .unwrap_or(now);
    // Event bars start at bucket boundaries, which may precede the event itself.
    let first = slice
        .balances
        .iter()
        .map(|sample| sample.at)
        .filter(|at| *at >= start && *at <= now)
        .chain(
            slice
                .relics
                .iter()
                .map(|relic| relic.at)
                .chain(slice.trades.iter().map(|trade| trade.at))
                .filter(|at| *at >= start && *at <= now)
                .map(|at| (at / bucket * bucket).max(start)),
        )
        .min()
        .unwrap_or(start);
    let last = last.max(first);
    (first, last)
}

pub(super) fn chart(
    slice: &DataSlice,
    index: usize,
    hours: u64,
    changes: bool,
    now: u64,
) -> DataChart {
    let title = chart_title(index);
    let start = now.saturating_sub(hours * 3600);
    let bucket = match hours {
        1 => 300,
        6 => 1800,
        _ => 7200,
    };
    let mut values = BTreeMap::<u64, i128>::new();
    let mut current = None;
    let mut first_balance = None;
    let mut last_balance = None;
    let mut sample_count = 0;
    if index < 6 {
        let mut samples: Vec<_> = slice
            .balances
            .iter()
            .filter_map(|s| field(s, index).map(|v| (s.at, v)))
            .filter(|(at, _)| *at <= now)
            .collect();
        samples.sort_by_key(|s| s.0);
        current = samples.last().map(|(_, v)| *v);
        let mut previous: Option<(u64, u64)> = None;
        for (at, value) in samples.into_iter().filter(|(at, _)| *at >= start) {
            sample_count += 1;
            first_balance.get_or_insert(value);
            last_balance = Some(value);
            let display = if changes {
                previous
                    .filter(|(prior, _)| at - prior <= bucket * 2)
                    .map(|(_, p)| i128::from(value) - i128::from(p))
            } else {
                Some(i128::from(value))
            };
            previous = Some((at, value));
            if let Some(value) = display {
                values.insert(at, value);
            }
        }
    } else {
        let times: Vec<_> = if index == 6 {
            slice.relics.iter().map(|relic| relic.at).collect()
        } else {
            slice.trades.iter().map(|t| t.at).collect()
        };
        for at in times {
            if at >= start && at <= now {
                *values.entry((at / bucket * bucket).max(start)).or_default() += 1;
            }
        }
    }
    let total: i128 = values.values().sum();
    let bars = changes || index >= 6;
    let (first, last) = observed_bounds(slice, start, now, bucket);
    let plot = plot(
        values.into_iter().collect(),
        bars,
        first,
        last,
        bucket * 2,
        |at, value| {
            if index >= 6 {
                let end = ((at / bucket + 1) * bucket).min(now);
                bucket_detail(at, end, value)
            } else {
                format!(
                    "{} · {}{}",
                    timestamp(at),
                    if changes { "Change " } else { "" },
                    number(value)
                )
            }
        },
    );
    let delta = (sample_count >= 2)
        .then_some(())
        .and(first_balance)
        .zip(last_balance)
        .map(|(a, b)| i128::from(b) - i128::from(a));
    let current_value = if index < 6 {
        current.map(i128::from)
    } else {
        Some(total)
    };
    let (axis_low, axis_high) = axis_labels(plot.low, plot.high);
    DataChart {
        exact_value: current_value
            .map(number)
            .unwrap_or_else(|| "—".into())
            .into(),
        title: title.into(),
        value: current_value
            .map(|n| axis_labels(n, n).0)
            .unwrap_or_else(|| "—".into())
            .into(),
        change: delta
            .filter(|v| *v != 0)
            .map(|v| format!("{}{}", if v > 0 { "+" } else { "" }, axis_labels(v, v).0))
            .unwrap_or_default()
            .into(),
        points: model(plot.points),
        path: plot.path.into(),
        bars,
        zero: plot.zero,
        direction: delta.map_or(0, |v| v.signum() as i32),
        axis_low: axis_low.into(),
        axis_high: axis_high.into(),
        axis_start: short_time(first).into(),
        axis_end: short_time(last).into(),
        span: format!(
            "{} – {} UTC · Range {} to {}",
            short_time(start),
            short_time(now),
            number(plot.low),
            number(plot.high)
        )
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::data::{BalanceSample, RelicOpening};
    use slint::Model;

    fn opened<const N: usize>(times: [u64; N]) -> Vec<RelicOpening> {
        times
            .map(|at| RelicOpening {
                id: String::new(),
                at,
            })
            .into()
    }

    #[test]
    fn partial_buckets_and_sparse_changes_are_honest() {
        let slice = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 100,
                    platinum: Some(1),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3400,
                    platinum: Some(3),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3700,
                    platinum: Some(9),
                    ..Default::default()
                },
            ],
            relics: opened([101, 3599, 3700]),
            ..Default::default()
        };
        let changes = chart(&slice, 0, 1, true, 3600);
        assert_eq!(changes.points.row_count(), 0);
        let events = chart(&slice, 6, 1, false, 3600);
        assert_eq!(events.value, "2");
        assert!(!events.points.row_data(1).unwrap().detail.contains("01:05"));
        let only_one = chart(&slice, 0, 1, false, 7001);
        assert_eq!(only_one.change, "");
    }
    #[test]
    fn intraday_change_scale_includes_zero_and_both_signs() {
        let slice = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 3400,
                    platinum: Some(8),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3500,
                    platinum: Some(5),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3550,
                    platinum: Some(9),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let chart = chart(&slice, 0, 1, true, 3600);
        assert_eq!(chart.axis_low, "-3");
        assert_eq!(chart.axis_high, "4");
        assert!(chart.zero > 0.1 && chart.zero < 0.9);
        assert!((chart.points.row_data(0).unwrap().y - 0.9).abs() < 0.0001);
        assert!((chart.points.row_data(1).unwrap().y - 0.1).abs() < 0.0001);
    }
    #[test]
    fn intraday_keeps_observation_times_and_event_buckets() {
        let slice = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 3500,
                    platinum: Some(5),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3550,
                    platinum: Some(8),
                    ..Default::default()
                },
            ],
            relics: opened([3500, 3550]),
            ..Default::default()
        };
        let balance = chart(&slice, 0, 1, false, 3600);
        assert_eq!(balance.points.row_count(), 2);
        assert!(
            balance
                .points
                .row_data(0)
                .unwrap()
                .detail
                .contains("00:58 UTC")
        );
        assert!(balance.path.contains('L'));
        let events = chart(&slice, 6, 1, false, 3600);
        assert_eq!(events.points.row_count(), 1);
        assert!(events.points.row_data(0).unwrap().detail.contains(" · 2"));
    }
}
