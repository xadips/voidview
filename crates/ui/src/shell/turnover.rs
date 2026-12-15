use super::State;
use crate::{MainWindow, TurnoverModel, TurnoverRow, TurnoverShare};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    rc::Rc,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use warframe_acquisition::{RelicsRunHttp, TurnoverCache, TurnoverSnapshot};

#[derive(Default)]
struct View {
    snapshot: Option<TurnoverSnapshot>,
    query: String,
    sort: i32,
    ascending: bool,
    page: usize,
}
fn render(ui: &MainWindow, view: &View) {
    let global = ui.global::<TurnoverModel>();
    let Some(snapshot) = &view.snapshot else {
        return;
    };
    let covered = 7 - snapshot.missing.len();
    global.set_has_data(!snapshot.rankings.is_empty());
    global.set_status(format!("{} to {} UTC · {covered}/7 days available{} · items without a record on an available day have no reported trades", snapshot.dates[0], snapshot.dates[6], if snapshot.missing.is_empty() { String::new() } else { format!(" · missing: {}", snapshot.missing.join(", ")) }).into());
    let mut ranks: Vec<_> = snapshot
        .rankings
        .iter()
        .filter(|r| r.name.to_lowercase().contains(&view.query.to_lowercase()))
        .collect();
    ranks.sort_by(|a, b| {
        let order = match view.sort {
            0 => a.name.cmp(&b.name),
            1 => b.volume.cmp(&a.volume),
            2 => (b.value / b.volume as f64).total_cmp(&(a.value / a.volume as f64)),
            _ => b.value.total_cmp(&a.value),
        };
        let order = if view.ascending {
            order.reverse()
        } else {
            order
        };
        order.then_with(|| a.name.cmp(&b.name))
    });
    const PAGE_SIZE: usize = 50;
    let total_rows = ranks.len();
    let pages = total_rows.div_ceil(PAGE_SIZE).max(1);
    let page = view.page.min(pages - 1);
    global.set_page_status(format!("Page {} of {} · {} items", page + 1, pages, total_rows).into());
    global.set_can_previous(page > 0);
    global.set_can_next(page + 1 < pages);
    global.set_sort_column(view.sort);
    global.set_sort_reversed(view.ascending);
    render_categories(ui, snapshot);
    let rows = ranks
        .iter()
        .enumerate()
        .skip(page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|(i, r)| {
            let mut name = r.name.clone();
            if let Some(rank) = r.key.mod_rank {
                name.push_str(&format!(" · rank {rank}"));
            }
            if let Some(subtype) = &r.key.subtype {
                name.push_str(&format!(" · {subtype}"));
            }
            if r.key.amber_stars.is_some() || r.key.cyan_stars.is_some() {
                name.push_str(&format!(
                    " · {} amber / {} cyan",
                    r.key.amber_stars.unwrap_or(0),
                    r.key.cyan_stars.unwrap_or(0)
                ));
            }
            TurnoverRow {
                rank: format!("{}", i + 1).into(),
                name: name.into(),
                volume: format!("{:.1}/day", r.volume as f64 / covered.max(1) as f64).into(),
                price: format!("{:.1}", r.value / r.volume as f64).into(),
                value: format!(
                    "{} · {}",
                    super::data::number((r.value / covered.max(1) as f64).round() as i128),
                    super::data::number(r.value.round() as i128)
                )
                .into(),
                days: format!("{}/{}", r.observed_days, covered).into(),
                icon: category_icon(category(r)).into(),
                image: Default::default(),
                has_image: false,
            }
        })
        .collect::<Vec<_>>();
    global.set_rows(ModelRc::new(VecModel::from(rows)));
    ui.invoke_artwork_view_changed();
}
fn category(r: &warframe_acquisition::TurnoverRanking) -> usize {
    let n = &r.name;
    if n.ends_with(" Set") {
        0
    } else if n.ends_with(" Relic") {
        1
    } else if n.starts_with("Ayatan ") && n.ends_with(" Sculpture") {
        2
    } else if n.starts_with("Arcane ") {
        3
    } else if n.contains(" Prime ") {
        4
    } else if r.key.mod_rank.is_some() {
        5
    } else {
        6
    }
}
pub(super) fn category_icon(category: usize) -> &'static str {
    [
        "M 4 5 H 20 V 19 H 4 Z M 4 10 H 20 M 12 5 V 19",
        "M 12 2 L 19 6 L 21 12 L 18 19 L 12 22 L 6 19 L 3 12 L 5 6 Z M 12 4 L 9 12 L 12 20 L 15 12 Z",
        "M 12 2 L 15 8 L 21 12 L 15 16 L 12 22 L 9 16 L 3 12 L 9 8 Z M 12 8 L 16 12 L 12 16 L 8 12 Z",
        "M 7 3 H 17 L 21 12 L 17 21 H 7 L 3 12 Z M 8 12 L 12 7 L 16 12 L 12 17 Z",
        "M 12 2 L 21 12 L 12 22 L 3 12 Z M 12 5 V 19 M 5 12 H 19",
        "M 5 3 H 19 V 21 H 5 Z M 8 7 H 16 M 8 11 H 16 M 8 15 H 13",
        "M 12 3 L 20 8 V 16 L 12 21 L 4 16 V 8 Z M 4 8 L 12 13 L 20 8 M 12 13 V 21",
    ][category]
}
fn render_categories(ui: &MainWindow, snapshot: &TurnoverSnapshot) {
    let total: f64 = snapshot.rankings.iter().map(|r| r.value).sum();
    let mut groups = [0.0; 7];
    for r in &snapshot.rankings {
        groups[category(r)] += r.value;
    }
    let labels = [
        "Sets",
        "Relics",
        "Sculptures",
        "Arcanes",
        "Prime",
        "Ranked",
        "Other",
    ];
    let colors = [
        0xd8b04a, 0x8ca6bb, 0x9d87c6, 0x69b5a7, 0xd38672, 0x7d99d2, 0x7f858e,
    ];
    let shares = labels
        .iter()
        .zip(groups)
        .zip(colors)
        .map(|((label, value), color)| TurnoverShare {
            label: format!(
                "{} {:.0}%",
                label,
                if total > 0.0 {
                    value / total * 100.0
                } else {
                    0.0
                }
            )
            .into(),
            fraction: if total > 0.0 {
                (value / total) as f32
            } else {
                0.0
            },
            color: slint::Color::from_rgb_u8((color >> 16) as u8, (color >> 8) as u8, color as u8),
        })
        .collect::<Vec<_>>();
    ui.global::<TurnoverModel>()
        .set_shares(ModelRc::new(VecModel::from(shares)));
}

fn start(ui: &MainWindow, state: &Rc<State>, view: Arc<Mutex<View>>, refresh: bool) {
    let global = ui.global::<TurnoverModel>();
    if global.get_busy() {
        return;
    }
    let Some(paths) = state.paths.clone() else {
        global.set_status("Market cache unavailable".into());
        return;
    };
    global.set_busy(true);
    let weak = ui.as_weak();
    let result = std::thread::Builder::new()
        .name("market-turnover".into())
        .spawn(move || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let cache = TurnoverCache::new(paths.cache.join("prices").join("turnover"));
            let snapshot = if refresh {
                RelicsRunHttp::new()
                    .map_or_else(|| cache.load(now), |source| cache.refresh(&source, now))
            } else {
                cache.load(now)
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<TurnoverModel>().set_busy(false);
                    view.lock().unwrap().snapshot = Some(snapshot);
                    render(&ui, &view.lock().unwrap());
                }
            });
        });
    if result.is_err() {
        global.set_busy(false);
        global.set_status("Could not start market data task".into());
    }
}
pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let view = Arc::new(Mutex::new(View {
        sort: 3,
        ..Default::default()
    }));
    let global = ui.global::<TurnoverModel>();
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let view = view.clone();
        global.on_load(move || {
            if let Some(ui) = weak.upgrade() {
                start(&ui, &state, view.clone(), false);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        let view = view.clone();
        global.on_refresh(move || {
            if let Some(ui) = weak.upgrade() {
                start(&ui, &state, view.clone(), true);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let view = view.clone();
        global.on_filter(move |query| {
            let mut guard = view.lock().unwrap();
            guard.query = query.to_string();
            guard.page = 0;
            drop(guard);
            if let Some(ui) = weak.upgrade() {
                render(&ui, &view.lock().unwrap());
            }
        });
    }
    {
        let weak = ui.as_weak();
        let view = view.clone();
        global.on_sort(move |sort| {
            let mut guard = view.lock().unwrap();
            if guard.sort == sort {
                guard.ascending = !guard.ascending;
            } else {
                guard.sort = sort;
                guard.ascending = false;
            }
            guard.page = 0;
            drop(guard);
            if let Some(ui) = weak.upgrade() {
                render(&ui, &view.lock().unwrap());
            }
        });
    }
    {
        let weak = ui.as_weak();
        global.on_page(move |direction| {
            let mut guard = view.lock().unwrap();
            if direction < 0 {
                guard.page = guard.page.saturating_sub(1);
            } else {
                guard.page = guard.page.saturating_add(1);
            }
            drop(guard);
            if let Some(ui) = weak.upgrade() {
                render(&ui, &view.lock().unwrap());
            }
        });
    }
}
