use std::collections::HashSet;
use std::rc::Rc;

use runtime::arbitrations::{ArbitrationSlice, HOUR, Rotation, Tiers};
use slint::{ModelRc, VecModel};

use super::State;
use crate::{ArbitrationRow, MainWindow, view::Page, view::timers::node_label};

const PAGE_SIZE: usize = 8;

#[derive(Default)]
pub(super) struct ArbitrationView {
    tier: i32,
    upcoming_offset: usize,
    past_offset: usize,
    search: String,
    hour: Option<i64>,
    jump_hint: String,
}

fn utc(timestamp: i64) -> String {
    let timestamp = u64::try_from(timestamp).unwrap_or(0);
    format!(
        "{} {:02}:00 UTC",
        warframe_acquisition::civil_date(timestamp),
        (timestamp / 3600) % 24
    )
}

fn display_time(timestamp: i64) -> String {
    let Ok(at) = time::OffsetDateTime::from_unix_timestamp(timestamp) else {
        return utc(timestamp);
    };
    let Ok(offset) = time::UtcOffset::local_offset_at(at) else {
        return utc(timestamp);
    };
    format_times(at, at.to_offset(offset))
}

fn format_times(at: time::OffsetDateTime, local: time::OffsetDateTime) -> String {
    let local_date = if local.date() == at.date() {
        String::new()
    } else {
        format!(
            "{:04}-{:02}-{:02} ",
            local.year(),
            u8::from(local.month()),
            local.day()
        )
    };
    format!(
        "{} · {}{:02}:{:02} local",
        utc(at.unix_timestamp()),
        local_date,
        local.hour(),
        local.minute()
    )
}

pub(super) fn next_rotation(
    schedule: &runtime::arbitrations::Schedule,
    now: i64,
) -> Option<&Rotation> {
    let index = schedule
        .rotations
        .partition_point(|rotation| rotation.start <= now);
    schedule.rotations.get(index)
}

pub(super) fn rotation_identity(rotation: &Rotation) -> String {
    format!("{}|{}", rotation.start, rotation.node)
}

fn tier_for<'a>(tiers: Option<&'a Tiers>, node: &str) -> &'a str {
    match tiers {
        Some(tiers) => tiers.nodes.get(node).map_or("Unrated", String::as_str),
        None => "Tier unknown",
    }
}

fn row(rotation: &Rotation) -> String {
    format!(
        "{} · {}",
        display_time(rotation.start),
        node_label(&rotation.node)
    )
}

fn matches_filter(rotation: &Rotation, tiers: Option<&Tiers>, filter: i32) -> bool {
    if filter == 0 {
        return true;
    }
    let Some(tiers) = tiers else {
        return false;
    };
    let index = match tiers.nodes.get(&rotation.node).map(String::as_str) {
        Some("S") => 0,
        Some("A") => 1,
        Some("B") => 2,
        Some("C") => 3,
        Some("D") => 4,
        None => 5,
        _ => return false,
    };
    filter & (1 << index) != 0
}

#[derive(Debug, Eq, PartialEq)]
enum ScheduleSearch<'a> {
    All,
    Nodes(HashSet<&'a str>),
    UtcHour(i64),
    UtcDay { start: i64, end: i64 },
    NoMatches,
}

impl ScheduleSearch<'_> {
    fn matches(&self, rotation: &Rotation) -> bool {
        match self {
            Self::All => true,
            Self::Nodes(nodes) => nodes.contains(rotation.node.as_str()),
            Self::UtcHour(start) => rotation.start == *start,
            Self::UtcDay { start, end } => (*start..*end).contains(&rotation.start),
            Self::NoMatches => false,
        }
    }
}

fn search_filter<'a>(
    query: &str,
    schedule: &'a runtime::arbitrations::Schedule,
) -> (ScheduleSearch<'a>, String) {
    let query = query.trim();
    if query.is_empty() {
        return (ScheduleSearch::All, String::new());
    }
    if looks_like_utc_date(query) {
        let utc_query = query.split_once(" UTC · ").map_or(query, |(date, _)| date);
        return match parse_utc_date(utc_query) {
            Ok(filter) => (filter, String::new()),
            Err(hint) => (ScheduleSearch::NoMatches, hint),
        };
    }

    // Resolve the query against the small set of distinct node ids once. The full forecast has
    // about 44,000 hourly entries, so paging and filtering then use cheap id membership checks.
    let needle = query.to_lowercase();
    let unique_nodes: HashSet<&str> = schedule
        .rotations
        .iter()
        .map(|rotation| rotation.node.as_str())
        .collect();
    let matches = unique_nodes
        .into_iter()
        .filter(|node| {
            let info = runtime::worldstate::data::names::node_info(node);
            let display = info.map_or(*node, |value| value.value.as_str());
            let mission = info.map_or("", |value| value.kind.as_str());
            [*node, display, mission]
                .iter()
                .any(|field| field.to_lowercase().contains(&needle))
        })
        .collect();
    (ScheduleSearch::Nodes(matches), String::new())
}

fn looks_like_utc_date(query: &str) -> bool {
    query.len() >= 5
        && query.as_bytes()[..4].iter().all(u8::is_ascii_digit)
        && query.as_bytes()[4] == b'-'
}

fn parse_utc_date(query: &str) -> Result<ScheduleSearch<'static>, String> {
    let query = query.strip_suffix(" UTC").unwrap_or(query).trim();
    let (date, time) = if query.len() == 10 {
        (query, None)
    } else if let Some((date, time)) = query.split_once(' ') {
        (date, Some(time))
    } else if let Some((date, time)) = query.split_once('T') {
        (date, Some(time.strip_suffix('Z').unwrap_or(time)))
    } else {
        return Err(
            "Use a valid UTC date or a whole-hour time such as 2026-12-15 18:00 UTC.".into(),
        );
    };
    if date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
        || !date
            .bytes()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return Err(
            "Use a valid UTC date or a whole-hour time such as 2026-12-15 18:00 UTC.".into(),
        );
    }
    let year = date.get(0..4).and_then(|value| value.parse::<i32>().ok());
    let month = date
        .get(5..7)
        .and_then(|value| value.parse::<u8>().ok())
        .and_then(|value| time::Month::try_from(value).ok());
    let day = date.get(8..10).and_then(|value| value.parse::<u8>().ok());
    let Some(day_start) = year
        .zip(month)
        .zip(day)
        .and_then(|((year, month), day)| time::Date::from_calendar_date(year, month, day).ok())
        .map(|date| date.midnight().assume_utc().unix_timestamp())
    else {
        return Err("Enter a real calendar date, for example 2026-12-15.".into());
    };
    let Some(time) = time else {
        return Ok(ScheduleSearch::UtcDay {
            start: day_start,
            end: day_start + 86_400,
        });
    };
    let time = time.strip_suffix(" UTC").unwrap_or(time);
    if time.len() != 5
        || time.as_bytes().get(2) != Some(&b':')
        || !time.as_bytes()[..2].iter().all(u8::is_ascii_digit)
        || !time.as_bytes()[3..5].iter().all(u8::is_ascii_digit)
    {
        return Err("Use a UTC date and time such as 2026-12-15 18:00 UTC.".into());
    }
    let hour = time[0..2].parse::<i64>().unwrap_or(24);
    let minute = time[3..5].parse::<i64>().unwrap_or(60);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return Err("Use a UTC date and time such as 2026-12-15 18:00 UTC.".into());
    }
    if minute != 0 {
        return Err("Arbitration starts are published on whole UTC hours; choose :00.".into());
    }
    let target = day_start + hour * HOUR;
    Ok(ScheduleSearch::UtcHour(target))
}

fn page(
    rows: &[&Rotation],
    page: &mut usize,
    tiers: Option<&Tiers>,
) -> (ModelRc<ArbitrationRow>, String, bool, bool) {
    let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
    *page = (*page).min(rows.len().saturating_sub(1));
    let items: Vec<ArbitrationRow> = rows
        .iter()
        .skip(*page)
        .take(PAGE_SIZE)
        .map(|rotation| ArbitrationRow {
            identity: rotation_identity(rotation).into(),
            time: display_time(rotation.start).into(),
            node: node_label(&rotation.node).into(),
            tier: tier_for(tiers, &rotation.node).into(),
        })
        .collect();
    let label = if rows.is_empty() {
        "0 rotations · page 1 of 1".to_owned()
    } else {
        let first = *page + 1;
        let last = (first + PAGE_SIZE - 1).min(rows.len());
        let range = format!("{first}–{last} of {}", rows.len());
        if (*page).is_multiple_of(PAGE_SIZE) {
            format!("{range} · page {} of {pages}", *page / PAGE_SIZE + 1)
        } else {
            range
        }
    };
    (
        ModelRc::new(VecModel::from(items)),
        label,
        *page > 0,
        *page + PAGE_SIZE < rows.len(),
    )
}

fn jump_to(
    query: &str,
    schedule: &runtime::arbitrations::Schedule,
    upcoming: &[&Rotation],
    past: &[&Rotation],
    now: i64,
    upcoming_page: &mut usize,
    past_page: &mut usize,
) -> (String, i32) {
    let filter = match parse_utc_date(query.trim()) {
        Ok(filter) => filter,
        Err(error) => return (error, 0),
    };
    let (start, end) = match filter {
        ScheduleSearch::UtcDay { start, end } => (start, end),
        ScheduleSearch::UtcHour(start) => (start, start + HOUR),
        _ => unreachable!(),
    };
    if end <= schedule.start() || start >= schedule.end() {
        return ("Date is outside the published schedule coverage.".into(), 0);
    }
    if let Some(index) = upcoming
        .iter()
        .position(|rotation| filter.matches(rotation))
    {
        *upcoming_page = index;
        return ("Showing a matching upcoming rotation.".into(), 1);
    }
    if let Some(index) = past.iter().position(|rotation| filter.matches(rotation)) {
        *past_page = index;
        return ("Showing a matching past rotation.".into(), 2);
    }
    if start <= now && now < end {
        return ("The current rotation is shown above.".into(), 3);
    }
    (
        "No rotation at this date matches the current search and tier filters.".into(),
        0,
    )
}

fn schedule_status(slice: &ArbitrationSlice, schedule: &runtime::arbitrations::Schedule) -> String {
    let tiers = slice.tiers.as_deref();
    let mut status = format!(
        "Source {} · coverage {} to {} (exclusive). Tiers: browse.wf / Arbitration Goons (arbi.guide).",
        schedule.source,
        utc(schedule.start()),
        utc(schedule.end())
    );
    if let Some(tiers) = tiers {
        let nodes: std::collections::HashSet<&str> = schedule
            .rotations
            .iter()
            .map(|rotation| rotation.node.as_str())
            .collect();
        let rated = nodes
            .iter()
            .filter(|node| tiers.nodes.contains_key(**node))
            .count();
        status.push_str(&format!(
            " Ratings cover {rated} of {} scheduled nodes.",
            nodes.len()
        ));
    }
    if slice.cached {
        status.push_str(" Showing cached schedule.");
    }
    if let Some(error) = &slice.schedule_error {
        status.push_str(&format!(
            " Schedule refresh failed: {error}. Showing retained data."
        ));
    }
    if slice.tiers_cached {
        status.push_str(" Showing cached tiers.");
    }
    if let Some(error) = &slice.tiers_error {
        status.push_str(&format!(" Tier refresh failed: {error}."));
        if tiers.is_some() {
            status.push_str(" Showing retained tiers.");
        }
    }
    if tiers.is_none() {
        status.push_str(" Tier evidence unavailable.");
    }
    status
}

impl State {
    pub(super) fn refresh_arbitrations(&self, ui: &MainWindow, slice: &ArbitrationSlice, now: i64) {
        self.refresh_arbitrations_with_jump(ui, slice, now, None);
    }

    fn refresh_arbitrations_with_jump(
        &self,
        ui: &MainWindow,
        slice: &ArbitrationSlice,
        now: i64,
        jump: Option<&str>,
    ) -> i32 {
        let mut view = self.arbitrations.borrow_mut();
        view.hour = Some(now.div_euclid(HOUR));
        ui.set_arbitrations_tier(view.tier);
        ui.set_arbitrations_search_text(view.search.clone().into());
        ui.set_arbitrations_tier_known(slice.tiers.is_some());
        let Some(schedule) = &slice.schedule else {
            ui.set_arbitrations_schedule_available(false);
            ui.set_arbitrations_search_hint("".into());
            ui.set_arbitrations_jump_hint(
                if jump.is_some() {
                    "Schedule unavailable."
                } else {
                    ""
                }
                .into(),
            );
            ui.set_arbitrations_status(format!("Schedule unavailable. {} Sources: browse.wf and Arbitration Goons (arbi.guide).", slice.schedule_error.as_deref().unwrap_or("Public source unavailable or still loading.")).into());
            ui.set_arbitrations_current("No schedule available".into());
            ui.set_arbitrations_current_tier("".into());
            ui.set_arbitrations_next("No schedule available".into());
            ui.set_arbitrations_next_tier("".into());
            ui.set_arbitrations_next_identity("".into());
            ui.set_arbitrations_countdown("".into());
            ui.set_arbitrations_upcoming(ModelRc::default());
            ui.set_arbitrations_past(ModelRc::default());
            ui.set_arbitrations_upcoming_page("—".into());
            ui.set_arbitrations_past_page("—".into());
            ui.set_arbitrations_upcoming_previous(false);
            ui.set_arbitrations_upcoming_next(false);
            ui.set_arbitrations_past_previous(false);
            ui.set_arbitrations_past_next(false);
            return 0;
        };
        ui.set_arbitrations_schedule_available(true);
        let tiers = slice.tiers.as_deref();
        let (search, search_hint) = search_filter(&view.search, schedule);

        ui.set_arbitrations_status(schedule_status(slice, schedule).into());
        let current = schedule.current(now);
        ui.set_arbitrations_current(
            current
                .map_or_else(
                    || "Outside schedule coverage".to_owned(),
                    |index| row(&schedule.rotations[index]),
                )
                .into(),
        );
        ui.set_arbitrations_current_tier(
            current
                .map_or("", |index| tier_for(tiers, &schedule.rotations[index].node))
                .into(),
        );
        let next = next_rotation(schedule, now);
        ui.set_arbitrations_next_identity(next.map_or_else(String::new, rotation_identity).into());
        ui.set_arbitrations_next(
            next.map_or_else(|| "No later rotation in published coverage".to_owned(), row)
                .into(),
        );
        ui.set_arbitrations_next_tier(
            next.map_or("", |rotation| tier_for(tiers, &rotation.node))
                .into(),
        );
        let upcoming: Vec<_> = schedule
            .rotations
            .iter()
            .filter(|rotation| {
                rotation.start > now
                    && search.matches(rotation)
                    && matches_filter(rotation, tiers, view.tier)
            })
            .collect();
        let past: Vec<_> = schedule
            .rotations
            .iter()
            .rev()
            .filter(|rotation| {
                rotation.start + HOUR <= now
                    && search.matches(rotation)
                    && matches_filter(rotation, tiers, view.tier)
            })
            .collect();
        let result = if let Some(query) = jump {
            let ArbitrationView {
                upcoming_offset,
                past_offset,
                ..
            } = &mut *view;
            let (hint, result) = jump_to(
                query,
                schedule,
                &upcoming,
                &past,
                now,
                upcoming_offset,
                past_offset,
            );
            view.jump_hint = hint;
            result
        } else {
            0
        };
        ui.set_arbitrations_search_hint(search_hint.into());
        ui.set_arbitrations_jump_hint(view.jump_hint.clone().into());
        let (items, label, previous, next) = page(&upcoming, &mut view.upcoming_offset, tiers);
        ui.set_arbitrations_upcoming(items);
        ui.set_arbitrations_upcoming_page(label.into());
        ui.set_arbitrations_upcoming_previous(previous);
        ui.set_arbitrations_upcoming_next(next);
        let (items, label, previous, next) = page(&past, &mut view.past_offset, tiers);
        ui.set_arbitrations_past(items);
        ui.set_arbitrations_past_page(label.into());
        ui.set_arbitrations_past_previous(previous);
        ui.set_arbitrations_past_next(next);
        drop(view);
        self.arbitrations_countdown(ui, slice, now);
        result
    }

    fn arbitrations_countdown(&self, ui: &MainWindow, slice: &ArbitrationSlice, now: i64) {
        let value = slice.schedule.as_ref().and_then(|schedule| {
            schedule
                .current(now)
                .map(|index| schedule.rotations[index].start + HOUR - now)
        });
        ui.set_arbitrations_countdown(
            value
                .map_or_else(String::new, |seconds| {
                    format!("Ends in {:02}:{:02}", seconds / 60, seconds % 60)
                })
                .into(),
        );
    }

    pub(super) fn tick_arbitrations(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_page() != Page::Timers.index() as i32 || !ui.get_arbitrations_open() {
            return;
        }
        let now = i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0);
        let slices = self.slices.borrow();
        if self.arbitrations.borrow().hour != Some(now.div_euclid(HOUR)) {
            self.refresh_arbitrations(&ui, &slices.arbitrations, now);
        } else {
            self.arbitrations_countdown(&ui, &slices.arbitrations, now);
        }
    }
}

fn wire_search_and_jump(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_search(move |query| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            {
                let mut view = state.arbitrations.borrow_mut();
                view.search = query.to_string();
                view.jump_hint.clear();
                view.upcoming_offset = 0;
                view.past_offset = 0;
            }
            state.refresh_arbitrations(
                &ui,
                &state.slices.borrow().arbitrations,
                i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_jump(move |query| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            return state.refresh_arbitrations_with_jump(
                &ui,
                &state.slices.borrow().arbitrations,
                i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
                Some(&query),
            );
        }
        0
    });
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_back(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            ui.set_arbitrations_open(false);
            state.arbitrations_timer.stop();
        }
    });
    wire_search_and_jump(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_set_tier(move |tier| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            {
                let mut view = state.arbitrations.borrow_mut();
                view.jump_hint.clear();
                if tier == 0 {
                    view.tier = 0;
                } else if (1..=6).contains(&tier) {
                    view.tier ^= 1 << (tier - 1);
                }
                view.upcoming_offset = 0;
                view.past_offset = 0;
            }
            state.refresh_arbitrations(
                &ui,
                &state.slices.borrow().arbitrations,
                i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_change_upcoming(move |delta| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            {
                let mut view = state.arbitrations.borrow_mut();
                view.jump_hint.clear();
                view.upcoming_offset = view
                    .upcoming_offset
                    .saturating_add_signed(delta as isize * PAGE_SIZE as isize);
            }
            state.refresh_arbitrations(
                &ui,
                &state.slices.borrow().arbitrations,
                i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_arbitrations_change_past(move |delta| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            {
                let mut view = state.arbitrations.borrow_mut();
                view.jump_hint.clear();
                view.past_offset = view
                    .past_offset
                    .saturating_add_signed(delta as isize * PAGE_SIZE as isize);
            }
            state.refresh_arbitrations(
                &ui,
                &state.slices.borrow().arbitrations,
                i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;
    use std::collections::BTreeMap;

    #[test]
    fn multiple_tiers_are_combined_and_unknown_evidence_is_preserved() {
        let tiers = Tiers {
            nodes: BTreeMap::from([
                ("one".into(), "S".into()),
                ("two".into(), "A".into()),
                ("three".into(), "B".into()),
            ]),
        };
        let rotation = |node: &str| Rotation {
            start: 0,
            node: node.into(),
        };
        assert!(matches_filter(&rotation("one"), Some(&tiers), 3));
        assert!(matches_filter(&rotation("two"), Some(&tiers), 3));
        assert!(!matches_filter(&rotation("three"), Some(&tiers), 3));
        assert!(!matches_filter(&rotation("missing"), None, 32));
        assert!(matches_filter(&rotation("missing"), Some(&tiers), 32));
        assert!(matches_filter(&rotation("missing"), None, 0));
    }

    #[test]
    fn tiers_distinguish_missing_evidence_and_unrated() {
        let rotation = Rotation {
            start: 0,
            node: "Node1".into(),
        };
        assert_eq!(tier_for(None, &rotation.node), "Tier unknown");
        assert!(!matches_filter(&rotation, None, 32));
        let tiers = Tiers {
            nodes: BTreeMap::from([("Node2".into(), "S".into())]),
        };
        assert_eq!(tier_for(Some(&tiers), &rotation.node), "Unrated");
        assert!(matches_filter(&rotation, Some(&tiers), 32));
        assert!(!matches_filter(&rotation, Some(&tiers), 1));
        assert!(matches_filter(&rotation, Some(&tiers), 0));
    }

    #[test]
    fn chronological_next_respects_the_published_schedule_bounds() {
        let start = runtime::arbitrations::VERIFIED_START;
        let schedule = runtime::arbitrations::Schedule {
            rotations: [start, start + HOUR]
                .into_iter()
                .map(|start| Rotation {
                    start,
                    node: "SolNode2".into(),
                })
                .collect(),
            source: "fixture".into(),
        };
        assert_eq!(
            next_rotation(&schedule, start - 1),
            schedule.rotations.first()
        );
        assert_eq!(next_rotation(&schedule, start), schedule.rotations.get(1));
        assert_eq!(
            next_rotation(&schedule, start + HOUR - 1),
            schedule.rotations.get(1)
        );
        assert_eq!(next_rotation(&schedule, start + HOUR), None);
        assert_eq!(next_rotation(&schedule, schedule.end()), None);
    }

    #[test]
    fn utc_search_jumps_to_schedule_hour_and_rejects_minutes_the_feed_cannot_supply() {
        let schedule = runtime::arbitrations::Schedule {
            rotations: (0..48)
                .map(|hour| Rotation {
                    start: runtime::arbitrations::VERIFIED_START + hour * HOUR,
                    node: "SolNode2".into(),
                })
                .collect(),
            source: "fixture".into(),
        };
        let target = utc(schedule.rotations[30].start);
        let (query, hint) = search_filter(&target, &schedule);
        assert!(hint.is_empty());
        assert_eq!(
            schedule
                .rotations
                .iter()
                .filter(|r| query.matches(r))
                .count(),
            1
        );
        assert!(query.matches(&schedule.rotations[30]));
        assert!(!query.matches(&schedule.rotations[29]));

        let date = target.get(..10).unwrap();
        let (day_query, _) = search_filter(date, &schedule);
        assert_eq!(
            schedule
                .rotations
                .iter()
                .filter(|rotation| day_query.matches(rotation))
                .count(),
            24
        );

        let (outside_query, _) = search_filter("2026-12-15", &schedule);
        assert_eq!(
            schedule
                .rotations
                .iter()
                .filter(|rotation| outside_query.matches(rotation))
                .count(),
            0,
            "date search cannot extend the supplied schedule coverage"
        );

        let (query, hint) = search_filter("2027-02-31", &schedule);
        assert_eq!(query, ScheduleSearch::NoMatches);
        assert!(hint.contains("real calendar date"));

        let (query, hint) = search_filter("2026-12-15 18:30 UTC", &schedule);
        assert_eq!(query, ScheduleSearch::NoMatches);
        assert!(hint.contains("whole UTC hours"));

        let (_, hint) = search_filter("2026-12-15 +1:00 UTC", &schedule);
        assert!(hint.contains("UTC date and time"));
    }

    #[test]
    fn local_times_include_date_when_the_local_day_differs() {
        let at = time::OffsetDateTime::from_unix_timestamp(1_766_966_400).unwrap();
        let east = time::UtcOffset::from_hms(3, 30, 0).unwrap();
        let west = time::UtcOffset::from_hms(-8, 0, 0).unwrap();
        assert_eq!(
            format_times(at, at.to_offset(east)),
            "2025-12-29 00:00 UTC · 03:30 local"
        );
        assert_eq!(
            format_times(at, at.to_offset(west)),
            "2025-12-29 00:00 UTC · 2025-12-28 16:00 local"
        );
        let at = time::OffsetDateTime::from_unix_timestamp(1_767_049_200).unwrap();
        assert_eq!(
            format_times(at, at.to_offset(east)),
            "2025-12-29 23:00 UTC · 2025-12-30 02:30 local"
        );
    }

    #[test]
    fn date_jump_finds_matching_filtered_rotation_and_rejects_bad_dates() {
        let start = runtime::arbitrations::VERIFIED_START;
        let schedule = runtime::arbitrations::Schedule {
            rotations: (0..60)
                .map(|hour| Rotation {
                    start: start + hour * HOUR,
                    node: "SolNode2".into(),
                })
                .collect(),
            source: "fixture".into(),
        };
        let now = start + 24 * HOUR;
        let future: Vec<_> = schedule
            .rotations
            .iter()
            .filter(|r| r.start > now)
            .collect();
        let past: Vec<_> = schedule
            .rotations
            .iter()
            .rev()
            .filter(|r| r.start + HOUR <= now)
            .collect();
        let mut future_offset = 0;
        let mut past_offset = 0;
        let target = future[7];
        assert_eq!(
            jump_to(
                &utc(target.start),
                &schedule,
                &future,
                &past,
                now,
                &mut future_offset,
                &mut past_offset
            )
            .1,
            1
        );
        assert_eq!(future_offset, 7);
        let (rows, label, previous, next) = page(&future, &mut future_offset, None);
        assert_eq!(
            rows.row_data(0).unwrap().identity,
            rotation_identity(target)
        );
        assert!(label.starts_with("8–15 of "));
        assert!(!label.contains("page"));
        assert!(previous && next);
        let target = past[13];
        assert_eq!(
            jump_to(
                &utc(target.start),
                &schedule,
                &future,
                &past,
                now,
                &mut future_offset,
                &mut past_offset
            )
            .1,
            2
        );
        assert_eq!(past_offset, 13);
        let (hint, result) = jump_to(
            "2027-02-31",
            &schedule,
            &future,
            &past,
            now,
            &mut future_offset,
            &mut past_offset,
        );
        assert_eq!(result, 0);
        assert!(hint.contains("real calendar date"));
        let (hint, result) = jump_to(
            "2036-01-01",
            &schedule,
            &future,
            &past,
            now,
            &mut future_offset,
            &mut past_offset,
        );
        assert_eq!(result, 0);
        assert!(hint.contains("outside"));
        let (hint, result) = jump_to(
            &utc(start + 35 * HOUR),
            &schedule,
            &[],
            &[],
            now,
            &mut future_offset,
            &mut past_offset,
        );
        assert_eq!(result, 0);
        assert!(hint.contains("current search and tier filters"));
    }

    #[test]
    fn full_forecast_search_resolves_node_metadata_once_and_measures_lookup() {
        let schedule = runtime::arbitrations::Schedule {
            rotations: (0..44_000)
                .map(|hour| Rotation {
                    start: runtime::arbitrations::VERIFIED_START + hour * HOUR,
                    node: if hour % 2 == 0 {
                        "SolNode2"
                    } else {
                        "SolNode1"
                    }
                    .into(),
                })
                .collect(),
            source: "fixture".into(),
        };
        let started = std::time::Instant::now();
        let (query, hint) = search_filter("mobile defense", &schedule);
        let matches = schedule
            .rotations
            .iter()
            .filter(|rotation| query.matches(rotation))
            .count();
        let elapsed = started.elapsed();
        assert!(hint.is_empty());
        assert_eq!(matches, 22_000);
        eprintln!("44,000-row mission search + filter: {elapsed:?}; {matches} matches");

        let exact_time = utc(schedule.rotations[30_000].start);
        let (date_query, _) = search_filter(&exact_time, &schedule);
        assert_eq!(
            schedule
                .rotations
                .iter()
                .filter(|rotation| date_query.matches(rotation))
                .count(),
            1
        );
    }
}
