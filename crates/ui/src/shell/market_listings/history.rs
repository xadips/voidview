use super::State;
use crate::{HistoryPlotPoint, MainWindow};
use runtime::mastery_prices::QuoteStatus;
use runtime::selling::{HistoryPoint, SellingIntent};
use slint::{Model, ModelRc, VecModel};
use std::fmt::Write;
use std::rc::Rc;

impl State {
    pub(super) fn refresh_history_view(&self, ui: &MainWindow, slices: &runtime::Slices) {
        if !ui.get_public_listings_statistics() {
            return;
        }
        let current = self.public_listings.borrow();
        let history = current
            .as_ref()
            .and_then(|i| slices.selling.history.as_ref().filter(|h| h.key == i.key));
        let status = match history.map(|h| h.status) {
            None | Some(QuoteStatus::Loading) => "Loading statistics…",
            Some(QuoteStatus::Available) => {
                "Closed trades · median and moving average in platinum · bars show volume"
            }
            Some(QuoteStatus::NoSellers) => "No historical data for this item.",
            Some(QuoteStatus::Unavailable) => "Statistics unavailable. Retry to try again.",
            Some(QuoteStatus::Stale) => "Cached statistics · Refresh to retry.",
        };
        let points = history
            .map(|h| {
                if ui.get_public_listings_daily() {
                    h.days.as_ref()
                } else {
                    h.hours.as_ref()
                }
            })
            .unwrap_or(&[]);
        let points: Vec<_> = points
            .iter()
            .filter(|p| {
                p.median.is_finite()
                    && p.low.is_finite()
                    && p.high.is_finite()
                    && p.moving_avg.is_none_or(f64::is_finite)
            })
            .collect();
        ui.set_public_history_status(
            if points.is_empty()
                && matches!(history.map(|h| h.status), Some(QuoteStatus::Available))
            {
                "No data for this period."
            } else {
                status
            }
            .into(),
        );
        let (low, high) = bounds(&points);
        ui.set_public_history_low(format!("{low:.1}p").into());
        ui.set_public_history_high(format!("{high:.1}p").into());
        let first = points.first().map_or(0, |p| p.time);
        let last = points.last().map_or(first, |p| p.time);
        let x = |n: usize| {
            if last <= first {
                500.0
            } else {
                (points[n].time - first) as f64 * 1000.0 / (last - first) as f64
            }
        };
        let y = |v: f64| 1000.0 - 1000.0 * ((v - low) / (high - low));
        let mut median = String::new();
        let mut average = String::new();
        let mut band = String::new();
        let mut average_started = false;
        for (i, p) in points.iter().enumerate() {
            let _ = write!(
                median,
                "{} {:.2} {:.2} ",
                if i == 0 { "M" } else { "L" },
                x(i),
                y(p.median)
            );
            let _ = write!(
                band,
                "{} {:.2} {:.2} ",
                if i == 0 { "M" } else { "L" },
                x(i),
                y(p.high)
            );
            if let Some(avg) = p.moving_avg {
                let _ = write!(
                    average,
                    "{} {:.2} {:.2} ",
                    if average_started { "L" } else { "M" },
                    x(i),
                    y(avg)
                );
                average_started = true;
            } else {
                average_started = false;
            }
        }
        for (i, p) in points.iter().enumerate().rev() {
            let _ = write!(band, "L {:.2} {:.2} ", x(i), y(p.low));
        }
        if !points.is_empty() {
            band.push('Z');
        }
        let max_volume = points.iter().map(|p| p.volume).max().unwrap_or(1).max(1);
        let data = points
            .iter()
            .enumerate()
            .map(|(i, p)| HistoryPlotPoint {
                x: (x(i) / 1000.0) as f32,
                date: format_date(p.time).into(),
                volume: p.volume as f32 / max_volume as f32,
                detail: point_detail(p).into(),
            })
            .collect::<Vec<_>>();
        ui.set_public_history_median_path(median.into());
        ui.set_public_history_average_path(average.into());
        ui.set_public_history_band_path(band.into());
        let current = ui.get_public_history_points();
        if current.row_count() != data.len() || current.iter().zip(&data).any(|(a, b)| a != *b) {
            ui.set_public_history_points(ModelRc::new(VecModel::from(data)));
        }
    }
}

fn bounds(points: &[&HistoryPoint]) -> (f64, f64) {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for p in points {
        for value in [Some(p.low), Some(p.high), Some(p.median), p.moving_avg]
            .into_iter()
            .flatten()
        {
            low = low.min(value);
            high = high.max(value);
        }
    }
    if !low.is_finite() || !high.is_finite() {
        return (0.0, 1.0);
    }
    let padding = ((high - low) * 0.05).max(0.5);
    ((low - padding).max(0.0), high + padding)
}
fn format_date(timestamp: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(timestamp)
        .ok()
        .map_or_else(
            || "Unknown date".to_owned(),
            |d| {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02} UTC",
                    d.year(),
                    u8::from(d.month()),
                    d.day(),
                    d.hour(),
                    d.minute()
                )
            },
        )
}
fn point_detail(p: &HistoryPoint) -> String {
    let date = format_date(p.time);
    let avg = p
        .moving_avg
        .map_or_else(|| "—".to_owned(), |v| format!("{v:.1}p"));
    format!(
        "{date} · Median {:.1}p · Average {avg} · Range {:.1}–{:.1}p · Volume {}",
        p.median, p.low, p.high, p.volume
    )
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_public_history_toggle(move |show| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let key = if show {
            state
                .public_listings
                .borrow()
                .as_ref()
                .map(|i| i.key.clone())
        } else {
            None
        };
        state.runtime.dispatch(SellingIntent::SetHistory(key));
        state.refresh_history_view(&ui, &state.slices.borrow());
    });
    let weak = Rc::downgrade(state);
    ui.on_public_history_range(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.refresh_history_view(&ui, &state.slices.borrow());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_history_refresh(move || {
        if let Some(state) = weak.upgrade()
            && let Some(i) = state.public_listings.borrow().as_ref()
        {
            state
                .runtime
                .dispatch(SellingIntent::RefreshHistory(i.key.clone()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_include_moving_average_and_handle_flat_or_missing_data() {
        let p = HistoryPoint {
            time: 0,
            median: 10.0,
            moving_avg: Some(20.0),
            low: 10.0,
            high: 10.0,
            volume: 0,
        };
        let (lo, hi) = bounds(&[&p]);
        assert!(lo < 10.0 && hi > 20.0);
        assert_eq!(bounds(&[]), (0.0, 1.0));
        assert!(point_detail(&p).contains("1970-01-01 00:00 UTC"));
    }
}
