mod analytics;
pub(super) mod art;
mod intraday;
mod trade;
use super::{About, State, ViewContext};
use crate::{DataChart, DataModel, DataPoint, DataTrade, MainWindow};
use runtime::Slices;
use runtime::access::AccessMode;
use runtime::data::{BalanceSample, DataIntent, DataSlice, Trade, TradeKind};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::BTreeMap;
use std::io::Write;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};
use trade::{display_category, ranked_offer};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn date(day: u64) -> String {
    i64::try_from(day.saturating_mul(86400))
        .ok()
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map_or_else(
            || "Unknown date".into(),
            |d| {
                format!(
                    "{:04}-{:02}-{:02} UTC",
                    d.year(),
                    u8::from(d.month()),
                    d.day()
                )
            },
        )
}
pub(super) fn number(value: i128) -> String {
    let raw = value.unsigned_abs().to_string();
    let mut result = String::new();
    if value < 0 {
        result.push('-');
    }
    for (i, ch) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}
fn axis_labels(low: i128, high: i128) -> (String, String) {
    fn compact(value: i128, precision: usize) -> String {
        let abs = value.unsigned_abs();
        let (scale, suffix) = if abs >= 1_000_000_000 {
            (1_000_000_000_f64, "B")
        } else if abs >= 1_000_000 {
            (1_000_000_f64, "M")
        } else if abs >= 10_000 {
            (1_000_f64, "K")
        } else {
            return number(value);
        };
        let mut v = format!("{:.*}", precision, value as f64 / scale);
        if v.contains('.') {
            while v.ends_with('0') {
                v.pop();
            }
            if v.ends_with('.') {
                v.pop();
            }
        }
        format!("{v}{suffix}")
    }
    for precision in 1..=6 {
        let a = compact(low, precision);
        let b = compact(high, precision);
        if a != b || low == high {
            return (a, b);
        }
    }
    (number(low), number(high))
}
fn short_date(day: u64, year: bool) -> String {
    i64::try_from(day.saturating_mul(86400))
        .ok()
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map_or_else(
            || "Unknown".into(),
            |d| {
                let month = [
                    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov",
                    "Dec",
                ][usize::from(u8::from(d.month()) - 1)];
                if year {
                    format!("{month} {} {}", d.day(), d.year())
                } else {
                    format!("{month} {}", d.day())
                }
            },
        )
}
fn timestamp(at: u64) -> String {
    i64::try_from(at)
        .ok()
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map_or_else(
            || "Unknown time".into(),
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
fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}
fn field(sample: &BalanceSample, index: usize) -> Option<u64> {
    match index {
        0 => sample.platinum,
        1 => sample.credits,
        2 => sample.endo,
        3 => sample.ducats,
        4 => sample.aya,
        5 => sample.vitus,
        _ => None,
    }
}
fn daily(slice: &DataSlice, index: usize) -> BTreeMap<u64, u64> {
    let mut result = BTreeMap::new();
    if index < 6 {
        let mut samples: Vec<_> = slice.balances.iter().collect();
        samples.sort_by_key(|s| s.at);
        for sample in samples {
            if let Some(value) = field(sample, index) {
                result.insert(sample.at / 86400, value);
            }
        }
    } else {
        let times: Vec<_> = if index == 6 {
            slice.relics.clone()
        } else {
            slice.trades.iter().map(|t| t.at).collect()
        };
        for at in times {
            *result.entry(at / 86400).or_insert(0_u64) += 1;
        }
    }
    result
}
fn observed_days(slice: &DataSlice, cutoff: u64, today: u64) -> (u64, u64) {
    let profile_start = slice
        .balances
        .iter()
        .map(|sample| sample.at / 86400)
        .chain(slice.relics.iter().map(|at| at / 86400))
        .chain(slice.trades.iter().map(|trade| trade.at / 86400))
        .filter(|day| *day >= cutoff && *day <= today)
        .min()
        .unwrap_or(today);
    let first = cutoff.max(profile_start);
    let last = slice
        .balances
        .iter()
        .map(|sample| sample.at / 86400)
        .chain(slice.relics.iter().map(|at| at / 86400))
        .chain(slice.trades.iter().map(|trade| trade.at / 86400))
        .filter(|day| *day >= first && *day <= today)
        .max()
        .unwrap_or(today);
    (first, last)
}

fn chart(slice: &DataSlice, index: usize, range: i32, changes: bool, now: u64) -> DataChart {
    if range < 0 {
        return intraday::chart(slice, index, range.unsigned_abs() as u64, changes, now);
    }
    let today = now / 86400;
    let title = [
        "Platinum",
        "Credits",
        "Endo",
        "Ducats",
        "Aya",
        "Vitus Essence",
        "Relics opened",
        "Trades",
    ][index];
    let all = daily(slice, index);
    let cutoff = if range <= 0 {
        0
    } else {
        today.saturating_sub(range as u64 - 1)
    };
    let current = if index < 6 {
        all.last_key_value().map(|(_, v)| i128::from(*v))
    } else {
        Some(all.range(cutoff..=today).map(|(_, v)| i128::from(*v)).sum())
    };
    let mut previous: Option<(u64, u64)> = None;
    let mut values = Vec::new();
    for (&day, &value) in &all {
        let display = if changes && index < 6 {
            previous
                .filter(|(prior, _)| prior.saturating_add(1) == day)
                .map(|(_, p)| i128::from(value) - i128::from(p))
        } else {
            Some(i128::from(value))
        };
        previous = Some((day, value));
        if day >= cutoff
            && day <= today
            && let Some(value) = display
        {
            values.push((day, value));
        }
    }
    let bars = changes || index >= 6;
    let (first, last) = observed_days(slice, cutoff, today);
    let delta = if index < 6 {
        all.range(first..=today)
            .next()
            .zip(all.range(first..=today).next_back())
            .filter(|(a, b)| a.0 != b.0)
            .map(|(a, b)| i128::from(*b.1) - i128::from(*a.1))
    } else {
        None
    };
    let change = delta
        .filter(|v| *v != 0)
        .map(|v| format!("{}{}", if v > 0 { "+" } else { "" }, axis_labels(v, v).0))
        .unwrap_or_default();
    let plot = plot(values, bars, first, last, 1, |day, value| {
        format!("{} · {}", date(day), number(value))
    });
    let (axis_low, axis_high) = axis_labels(plot.low, plot.high);
    let year = |day: u64| {
        i64::try_from(day.saturating_mul(86400))
            .ok()
            .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
            .map(|date| date.year())
    };
    let show_year = year(first) != year(last);
    DataChart {
        title: title.into(),
        value: current
            .map(|v| axis_labels(v, v).0)
            .unwrap_or_else(|| "—".into())
            .into(),
        exact_value: current.map(number).unwrap_or_else(|| "—".into()).into(),
        change: change.into(),
        points: model(plot.points),
        path: plot.path.into(),
        bars,
        zero: plot.zero,
        direction: delta.map_or(0, |delta| {
            if delta > 0 {
                1
            } else if delta < 0 {
                -1
            } else {
                0
            }
        }),
        axis_low: axis_low.into(),
        axis_high: axis_high.into(),
        axis_start: short_date(first, show_year).into(),
        axis_end: short_date(last, show_year).into(),
        span: format!(
            "{} – {} · Range {} to {}",
            date(first).replace(" UTC", ""),
            date(last).replace(" UTC", ""),
            number(plot.low),
            number(plot.high)
        )
        .into(),
    }
}
struct Plot {
    points: Vec<DataPoint>,
    path: String,
    zero: f32,
    low: i128,
    high: i128,
}
fn plot(
    values: Vec<(u64, i128)>,
    bars: bool,
    first: u64,
    last: u64,
    gap: u64,
    detail: impl Fn(u64, i128) -> String,
) -> Plot {
    let low = values
        .iter()
        .map(|(_, v)| *v)
        .min()
        .unwrap_or(0)
        .min(if bars { 0 } else { i128::MAX });
    let high = values
        .iter()
        .map(|(_, v)| *v)
        .max()
        .unwrap_or(0)
        .max(if bars { 0 } else { i128::MIN });
    let days: Vec<_> = values.iter().map(|(day, _)| *day).collect();
    let points: Vec<_> = values
        .into_iter()
        .enumerate()
        .map(|(index, (day, value))| DataPoint {
            edge: index == 0
                || index + 1 == days.len()
                || days[index - 1].saturating_add(gap) < day
                || day.saturating_add(gap) < days[index + 1],
            x: if first == last {
                0.5
            } else {
                0.02 + 0.96 * (day - first) as f32 / (last - first) as f32
            },
            y: if low == high {
                0.5
            } else {
                0.9 - 0.8 * (value - low) as f32 / (high - low) as f32
            },
            positive: value >= 0,
            detail: detail(day, value).into(),
        })
        .collect();
    let path = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            format!(
                "{} {} {}",
                if i == 0 || days[i - 1].saturating_add(gap) < days[i] {
                    "M"
                } else {
                    "L"
                },
                p.x * 1000.0,
                p.y * 1000.0
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let zero = if low == high {
        0.5
    } else {
        0.9 - 0.8 * (0 - low) as f32 / (high - low) as f32
    };
    Plot {
        points,
        path,
        zero,
        low,
        high,
    }
}
fn display_partner(name: &str) -> &str {
    name.trim_end()
        .trim_end_matches(|c: char| ('\u{e000}'..='\u{f8ff}').contains(&c))
        .trim_end()
}
fn trade_rows(
    slice: &DataSlice,
    filter: i32,
    query: &str,
    oldest: bool,
    partners: bool,
) -> Vec<DataTrade> {
    let query = query.trim().to_lowercase();
    let mut trades: Vec<_> = slice
        .trades
        .iter()
        .map(|t| {
            let offer = ranked_offer(t);
            let name = offer
                .as_ref()
                .map_or_else(|| art::clean_name(&t.item), |(name, _)| name.clone());
            let quantity = offer.as_ref().map_or(t.quantity, |(_, count)| *count);
            let category = display_category(t, offer.is_some());
            (t, name, quantity, category)
        })
        .filter(|(t, name, _, category)| {
            (filter == 0
                || filter
                    == match t.kind {
                        TradeKind::Sale => 1,
                        TradeKind::Purchase => 2,
                        TradeKind::Exchange => 3,
                    })
                && (query.is_empty()
                    || t.item.to_lowercase().contains(&query)
                    || name.to_lowercase().contains(&query)
                    || t.category.to_lowercase().contains(&query)
                    || category.to_lowercase().contains(&query)
                    || (partners
                        && t.partner
                            .as_ref()
                            .is_some_and(|p| p.to_lowercase().contains(&query))))
        })
        .collect();
    trades.sort_by_key(|(t, _, _, _)| t.at);
    if !oldest {
        trades.reverse();
    }
    trades
        .into_iter()
        .map(|(t, name, quantity, category)| DataTrade {
            item: name.into(),
            image2: Default::default(),
            has_image2: false,
            image: Default::default(),
            has_image: false,
            key: serde_json::to_string(t).unwrap_or_default().into(),
            manual: t.source.eq_ignore_ascii_case("manual"),
            time: timestamp(t.at).into(),
            kind: format!("{:?}", t.kind).into(),
            quantity: number(i128::from(quantity)).into(),
            category: category.into(),
            source: (if t.source.eq_ignore_ascii_case("EE.log") {
                "In-game trade"
            } else if t.source.eq_ignore_ascii_case("manual") {
                "Manual entry"
            } else {
                &t.source
            })
            .into(),
            icon: crate::shell::turnover::category_icon(analytics::category_index(category)).into(),
            amount: match t.kind {
                TradeKind::Sale => format!("+{}", number(i128::from(t.platinum))),
                TradeKind::Purchase => format!("−{}", number(i128::from(t.platinum))),
                TradeKind::Exchange => "Exchange".into(),
            }
            .into(),
            tone: match t.kind {
                TradeKind::Sale => 1,
                TradeKind::Purchase => -1,
                TradeKind::Exchange => 0,
            },
            partner: if partners {
                display_partner(t.partner.as_deref().unwrap_or_default()).into()
            } else {
                "".into()
            },
        })
        .collect()
}
pub(super) fn refresh(ui: &MainWindow, slices: &Slices, now: u64) {
    let m = ui.global::<DataModel>();
    let full = slices.setup.mode == AccessMode::Full;
    m.set_full(full);
    let empty = DataSlice::default();
    let slice = if full { &*slices.data } else { &empty };
    m.set_has_history(
        !slice.balances.is_empty() || !slice.trades.is_empty() || !slice.relics.is_empty(),
    );
    let status = if !full {
        "Full access is required for private account history.".into()
    } else if slice.loading {
        "Loading account history…".into()
    } else if let Some(error) = &slice.error {
        format!("Account history: {error}")
    } else if slice.balances.is_empty() && slice.trades.is_empty() && slice.relics.is_empty() {
        "All game accounts in this Voidview profile · UTC".into()
    } else {
        "All game accounts in this Voidview profile · UTC · gaps mean no data".into()
    };
    m.set_status(status.into());
    m.set_charts(if full {
        model(
            (0..8)
                .map(|i| chart(slice, i, m.get_range(), m.get_change(), now))
                .collect(),
        )
    } else {
        ModelRc::default()
    });
    let rows = trade_rows(
        slice,
        m.get_filter(),
        m.get_query().as_str(),
        m.get_oldest(),
        m.get_show_partners(),
    );
    let pages = rows.len().div_ceil(25).max(1);
    let page = (m.get_page().max(0) as usize).min(pages - 1);
    m.set_page(page as i32);
    m.set_page_label(
        format!(
            "Page {} of {} · {} {}",
            page + 1,
            pages,
            rows.len(),
            if rows.len() == 1 { "trade" } else { "trades" }
        )
        .into(),
    );
    m.set_can_next(page + 1 < pages);
    m.set_trades(model(rows.into_iter().skip(page * 25).take(25).collect()));
    let analytics = analytics::project(slice, m.get_show_partners());
    m.set_trade_count(analytics.count);
    m.set_income(analytics.income.into());
    m.set_expense(analytics.expense.into());
    m.set_net(analytics.net.into());
    m.set_categories(model(analytics.categories));
    m.set_sales(model(analytics.sales));
    m.set_purchases(model(analytics.purchases));
    m.set_partners(model(analytics.partners));
    if !full {
        m.set_feedback("".into());
        m.set_query("".into());
        m.set_show_partners(false);
    }
}
fn csv_cell(value: &str) -> String {
    let value = if value
        .trim_start_matches(' ')
        .starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
    {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    format!("\"{}\"", value.replace('"', "\"\""))
}
fn export(slice: &DataSlice, path: &str, json: bool, partners: bool) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("Enter a new export file path.".into());
    }
    #[cfg(windows)]
    let mut file = platform::paths::create_private_export(std::path::Path::new(path))
        .map_err(|e| format!("Could not create private local export: {e}"))?;
    #[cfg(not(windows))]
    let mut file = {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(path)
            .map_err(|e| format!("Could not create export: {e}"))?
    };
    let mut slice = slice.clone();
    if !partners {
        for trade in &mut slice.trades {
            trade.partner = None;
        }
    }
    let contents = if json {
        serde_json::to_string_pretty(&serde_json::json!({"balances": slice.balances, "relics": slice.relics, "trades": slice.trades})).map_err(|e| e.to_string())?
    } else {
        let mut csv =
            String::from("timestamp_utc,kind,item,quantity,platinum,partner,source,category\n");
        for t in &slice.trades {
            csv.push_str(&format!(
                "{},{:?},{},{},{},{},{},{}\n",
                t.at,
                t.kind,
                csv_cell(&t.item),
                t.quantity,
                t.platinum,
                csv_cell(t.partner.as_deref().unwrap_or("")),
                csv_cell(&t.source),
                csv_cell(&t.category)
            ));
        }
        csv
    };
    file.write_all(contents.as_bytes())
        .map_err(|e| format!("Could not write export: {e}"))
}
#[derive(serde::Deserialize)]
struct ImportedHistory {
    #[serde(default)]
    balances: Vec<BalanceSample>,
    #[serde(default)]
    relics: Vec<u64>,
    #[serde(default)]
    trades: Vec<Trade>,
}

/// Read an exported history JSON file for merging into this profile.
fn import(path: &str) -> Result<DataIntent, String> {
    if path.trim().is_empty() {
        return Err("Enter the path to an exported history JSON file.".into());
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("Could not read import file: {e}"))?;
    let imported: ImportedHistory = serde_json::from_str(&text).map_err(|e| {
        format!("Could not parse import file (choose a Voidview JSON history export): {e}")
    })?;
    if imported.trades.len() > 10_000
        || imported.relics.len() > 10_000
        || imported.balances.len() > 10_000
    {
        return Err("Import file is too large; nothing was imported.".into());
    }
    Ok(DataIntent::ImportHistory {
        trades: imported.trades,
        relics: imported.relics,
        balances: imported.balances,
    })
}
pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_update(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            refresh(&ui, &state.slices.borrow(), now());
            state.invalidate_artwork();
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_refresh(move || {
        if let Some(state) = weak.upgrade()
            && state.slices.borrow().setup.mode == AccessMode::Full
        {
            state.runtime.dispatch(DataIntent::Refresh);
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_record(move |kind, item, quantity, platinum, partner, category| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        if state.slices.borrow().setup.mode != AccessMode::Full { return; }
        let parsed = quantity.as_str().parse::<u32>().ok().filter(|v| *v > 0)
            .zip(platinum.as_str().parse::<u64>().ok());
        let invalid_names = item.trim().is_empty() || item.trim().len() > 256
            || category.trim().len() > 80 || partner.trim().len() > 80
            || [item.as_str(), category.as_str(), partner.as_str()].iter().any(|s| s.chars().any(char::is_control));
        let invalid_amounts = parsed.is_none_or(|(q, p)| q > 1_000_000
            || if kind == 2 { p != 0 } else { p == 0 || p > 1_000_000_000 });
        if invalid_names || invalid_amounts {
            ui.global::<DataModel>().set_feedback("Enter a valid item, quantity (1–1,000,000) and platinum (sales/purchases: 1–1,000,000,000; exchanges: 0). Names must be short and contain no control characters.".into());
            return;
        }
        let Some((quantity, platinum)) = parsed else { return };
        let trade = Trade {
            at: now(), kind: match kind { 1 => TradeKind::Purchase, 2 => TradeKind::Exchange, _ => TradeKind::Sale },
            item: item.trim().into(), quantity, platinum,
            partner: (!partner.trim().is_empty()).then(|| partner.trim().into()),
            source: "manual".into(),
            category: if category.trim().is_empty() { "Other".into() } else { category.trim().into() },
        };
        let id = state.runtime.dispatch(DataIntent::Record(trade));
        state.intents.borrow_mut().insert(id, "DATA RECORD");
        ui.global::<DataModel>().set_feedback("Trade submitted for recording.".into());
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_remove(move |key| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && state.slices.borrow().setup.mode == AccessMode::Full
            && let Ok(trade) = serde_json::from_str::<Trade>(key.as_str())
        {
            let id = state.runtime.dispatch(DataIntent::RemoveManual(trade));
            state.intents.borrow_mut().insert(id, "DATA TRADE");
            ui.global::<DataModel>()
                .set_feedback("Removal submitted.".into());
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_export_file(move |path, json| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            // Mode changes are serialized on this UI thread and mark setup pending.
            // Recheck the live snapshot so a stale UI cache cannot authorize an export.
            if state.slices.borrow().setup.mode != AccessMode::Full
                || state.setup_pending.get().is_some()
            {
                return;
            }
            let current = state.runtime.snapshot();
            if current.slices.setup.mode != AccessMode::Full {
                return;
            }
            let message = match export(
                &current.slices.data,
                path.as_str(),
                json,
                ui.global::<DataModel>().get_show_partners(),
            ) {
                Ok(()) => "Export saved.".into(),
                Err(e) => e,
            };
            ui.global::<DataModel>().set_feedback(message.into());
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_import_file(move |path| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            if state.slices.borrow().setup.mode != AccessMode::Full
                || state.setup_pending.get().is_some()
            {
                return;
            }
            let current = state.runtime.snapshot();
            if current.slices.setup.mode != AccessMode::Full {
                return;
            }
            match import(path.as_str()) {
                Ok(intent) => {
                    let id = state.runtime.dispatch(intent);
                    state.intents.borrow_mut().insert(id, "DATA IMPORT");
                    ui.global::<DataModel>()
                        .set_feedback("History import submitted (merging).".into());
                }
                Err(message) => ui.global::<DataModel>().set_feedback(message.into()),
            }
        }
    });
}
pub(super) fn record_outcome(state: &State, label: &str, outcome: &runtime::Outcome, text: &str) {
    if state.slices.borrow().setup.mode != AccessMode::Full {
        return;
    }
    if let Some(ui) = state.ui.upgrade() {
        let data = ui.global::<DataModel>();
        if label == "DATA IMPORT" {
            data.set_feedback(
                match outcome {
                    runtime::Outcome::Done => "History imported and merged.".into(),
                    runtime::Outcome::Accepted => "History import started.".into(),
                    runtime::Outcome::Failed(error) => {
                        format!("History import failed, {error}")
                    }
                }
                .into(),
            );
            return;
        }
        data.set_feedback(format!("Trade: {text}").into());
        if label == "DATA RECORD" && matches!(outcome, runtime::Outcome::Done) {
            data.set_recorded(data.get_recorded().wrapping_add(1));
        }
    }
}

impl State {
    pub(super) fn context(&self) -> ViewContext {
        ViewContext {
            now: platform::unix_now().unwrap_or(0),
            epochs: self.epochs.get(),
            delivered: self.delivered.get(),
            wakeups: self.wakeups.get(),
            scale: self.scale.get(),
            models: self.models.borrow().clone(),
            report_busy: self.report_busy.get(),
            report_result: self.report_result.borrow().clone(),
            artwork_cache: self.artwork_cache_text(),
            about: About {
                renderer: self.renderer_text(),
                ..self.about.clone()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;
    #[test]
    fn selected_period_uses_observed_extent_totals_and_exact_value() {
        let slice = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 86400,
                    credits: Some(300_000_000),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3 * 86400,
                    credits: Some(300_454_000),
                    ..Default::default()
                },
            ],
            relics: vec![86400, 86401, 3 * 86400],
            ..Default::default()
        };
        let balance = chart(&slice, 1, 7, false, 4 * 86400);
        assert_eq!(balance.exact_value, "300,454,000");
        assert_eq!(balance.value, "300.5M");
        assert_eq!(balance.change, "+454K");
        assert_eq!(balance.axis_start, "Jan 2");
        assert_eq!(balance.axis_end, "Jan 4");
        assert!((balance.points.row_data(0).unwrap().x - 0.02).abs() < 0.001);
        assert!((balance.points.row_data(1).unwrap().x - 0.98).abs() < 0.001);
        assert_eq!(chart(&slice, 6, 7, false, 4 * 86400).value, "3");
    }
    #[test]
    fn logged_ranked_offers_group_by_item_and_keep_original_transaction() {
        let rank0 = format!("Arcane Steadfast{}", "\u{e0a8}".repeat(5));
        let rank3 = format!(
            "Arcane Steadfast{}{}",
            "\u{e0aa}".repeat(3),
            "\u{e0a8}".repeat(2)
        );
        let trade = Trade {
            at: 1,
            kind: TradeKind::Purchase,
            item: format!("{rank3}, {rank0}, {rank0}"),
            quantity: 1,
            platinum: 90,
            partner: None,
            source: "EE.log".into(),
            category: "Bundle".into(),
        };
        let (name, count) = ranked_offer(&trade).unwrap();
        assert_eq!(name, "Arcane Steadfast · Rank 3 ×1 · Rank 0 ×2");
        assert_eq!(count, 3);
        assert_eq!(display_category(&trade, true), "Arcane");
        let mut six = trade.clone();
        six.item = vec![rank0.clone(); 6].join(", ");
        assert_eq!(
            ranked_offer(&six),
            Some(("Arcane Steadfast · Rank 0".into(), 6))
        );
        six.item = rank0.clone();
        six.quantity = 6;
        assert_eq!(
            ranked_offer(&six),
            Some(("Arcane Steadfast · Rank 0".into(), 6))
        );
        six.kind = TradeKind::Exchange;
        assert!(ranked_offer(&six).is_none());

        let slice = DataSlice {
            trades: vec![trade.clone()],
            ..Default::default()
        };
        let rows = trade_rows(&slice, 0, "rank 3", false, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].quantity, "3");
        assert_eq!(rows[0].amount, "−90");
        assert_eq!(rows[0].key, serde_json::to_string(&trade).unwrap());
        let totals = analytics::project(&slice, false);
        assert_eq!(totals.purchases[0].quantity, "3");
        assert_eq!(totals.expense, "90p");
        let mut mixed = trade.clone();
        mixed.item = format!("{rank0}, Other{}", "\u{e0a8}".repeat(5));
        assert!(ranked_offer(&mixed).is_none());
        let mut manual = trade;
        manual.source = "manual".into();
        assert!(ranked_offer(&manual).is_none());
    }
    #[test]
    fn compact_axes_distinguish_close_large_values() {
        let (low, high) = axis_labels(300_000_001, 300_000_009);
        assert_ne!(low, high);
        assert!(low.len() <= 12 && high.len() <= 12);
    }
    #[test]
    fn sparse_daily_balances_and_changes() {
        let s = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 86400,
                    platinum: Some(5),
                    ..Default::default()
                },
                BalanceSample {
                    at: 86401,
                    platinum: Some(8),
                    ..Default::default()
                },
                BalanceSample {
                    at: 3 * 86400,
                    platinum: Some(3),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            daily(&s, 0).values().copied().collect::<Vec<_>>(),
            vec![8, 3]
        );
        let c = chart(&s, 0, 7, true, 3 * 86400);
        assert_eq!(c.points.row_count(), 0); // Missing day is not a daily change.
    }
    #[test]
    fn daily_change_scale_includes_zero_for_negative_bars() {
        let slice = DataSlice {
            balances: vec![
                BalanceSample {
                    at: 86400,
                    platinum: Some(8),
                    ..Default::default()
                },
                BalanceSample {
                    at: 2 * 86400,
                    platinum: Some(3),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let chart = chart(&slice, 0, 7, true, 2 * 86400);
        assert_eq!(chart.axis_low, "-5");
        assert_eq!(chart.axis_high, "0");
        assert!((chart.zero - 0.1).abs() < 0.0001);
        assert!((chart.points.row_data(0).unwrap().y - 0.9).abs() < 0.0001);
    }
    #[test]
    fn export_omits_hidden_partners_and_wont_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let slice = DataSlice {
            trades: vec![Trade {
                at: 1,
                kind: TradeKind::Sale,
                item: "Item".into(),
                quantity: 1,
                platinum: 10,
                partner: Some("Private".into()),
                source: "manual".into(),
                category: "Other".into(),
            }],
            ..Default::default()
        };
        export(&slice, path.to_str().unwrap(), true, false).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("Private"));
        assert!(export(&slice, path.to_str().unwrap(), true, true).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    #[test]
    fn csv_quotes_and_trade_privacy() {
        assert_eq!(csv_cell("a,\"b"), "\"a,\"\"b\"");
        assert_eq!(csv_cell(" =cmd"), "\"' =cmd\"");
        let s = DataSlice {
            trades: vec![Trade {
                at: 0,
                kind: TradeKind::Sale,
                item: "Item".into(),
                quantity: 1,
                platinum: 10,
                partner: Some("Private".into()),
                source: "Manual".into(),
                category: "Other".into(),
            }],
            ..Default::default()
        };
        assert!(
            trade_rows(&s, 0, "item", false, false)[0]
                .partner
                .is_empty()
        );
        let mut ranked = s.trades[0].clone();
        ranked.item = "Focus Fire (RARE RANK 0)".into();
        assert_eq!(display_category(&ranked, false), "Mod");
        ranked.item = "Primed Fulmination (LEGENDARY RANK 10)".into();
        assert_eq!(display_category(&ranked, false), "Mod");
        ranked.category = "Arcane".into();
        assert_eq!(display_category(&ranked, false), "Arcane");
        assert!(trade_rows(&s, 0, "private", false, false).is_empty());
        assert_eq!(trade_rows(&s, 0, "private", false, true).len(), 1);
        let mut platform = s.clone();
        platform.trades[0].partner = Some("Private\u{e000} ".into());
        assert_eq!(
            trade_rows(&platform, 0, "", false, true)[0].partner,
            "Private"
        );
        assert_eq!(
            platform.trades[0].partner.as_deref(),
            Some("Private\u{e000} ")
        );
        assert_eq!(trade_rows(&s, 2, "", false, true).len(), 0);
    }

    #[test]
    fn export_json_and_import_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let slice = DataSlice {
            balances: vec![BalanceSample {
                at: 1_700_000_000,
                platinum: Some(500),
                credits: Some(1_000_000),
                endo: Some(50_000),
                ducats: Some(300),
                aya: Some(12),
                vitus: Some(40),
                trades_remaining: Some(15),
            }],
            relics: vec![1_700_000_100, 1_700_000_200],
            trades: vec![Trade {
                at: 1_700_000_300,
                kind: TradeKind::Sale,
                item: "Precision Intensify".into(),
                quantity: 1,
                platinum: 25,
                partner: Some("Tenno".into()),
                source: "EE.log".into(),
                category: "Mod".into(),
            }],
            ..Default::default()
        };
        export(&slice, path.to_str().unwrap(), true, true).unwrap();
        let intent = import(path.to_str().unwrap()).unwrap();
        match intent {
            DataIntent::ImportHistory {
                trades,
                relics,
                balances,
            } => {
                assert_eq!(trades, slice.trades);
                assert_eq!(relics, slice.relics);
                assert_eq!(balances, slice.balances);
            }
            _ => panic!("expected ImportHistory"),
        }
    }
}
