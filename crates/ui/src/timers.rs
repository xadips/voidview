#[path = "timers/activities.rs"]
mod activities;
#[path = "timers/circuit.rs"]
mod circuit;
#[path = "timers/imminent.rs"]
pub(crate) mod imminent;

use runtime::worldstate::WorldstateSlice;
use runtime::worldstate::data::cycles;
use runtime::worldstate::data::{ChallengeKind, Reward, Sortie, Window, Worldstate};

use super::{Page, PageData, SectionData, Stat, Tone, ViewContext, page_data, section, stat};

fn duration(ms: i64) -> String {
    runtime::presentation::countdown(ms, runtime::presentation::CountdownStyle::Minutes)
}

fn phase_icon(phase: cycles::Phase) -> &'static str {
    match phase {
        cycles::Phase::Day
        | cycles::Phase::Night
        | cycles::Phase::Cold
        | cycles::Phase::Warm
        | cycles::Phase::Fass
        | cycles::Phase::Vome => phase.label(),
        _ => "",
    }
}

fn timing(window: Window, now: i64) -> Option<String> {
    if window.expiry_ms <= now || window.activation_ms >= window.expiry_ms {
        None
    } else if now < window.activation_ms {
        Some(format!(
            "starts in {}",
            duration(window.activation_ms - now)
        ))
    } else {
        Some(format!("ends in {}", duration(window.expiry_ms - now)))
    }
}

fn push_section(sections: &mut Vec<SectionData>, title: &str, rows: Vec<Stat>) {
    if !rows.is_empty() {
        sections.push(section(title, rows));
    }
}

fn reward_text(reward: &Reward) -> String {
    runtime::presentation::reward_text(reward, "credits", "reward unavailable")
}

fn sortie_rows(title: &str, sortie: &Sortie, now: i64, rows: &mut Vec<Stat>) {
    let Some(time) = timing(sortie.window, now) else {
        return;
    };
    let faction = sortie
        .faction
        .as_ref()
        .map_or(String::new(), |f| format!(" ({f})"));
    rows.push(stat(
        title,
        format!("{}{faction} · {time}", sortie.boss),
        Tone::Plain,
    ));
    for (index, mission) in sortie.missions.iter().enumerate() {
        let modifier = mission
            .modifier
            .as_ref()
            .map_or(String::new(), |m| format!(" · {m}"));
        rows.push(stat(
            &format!("MISSION {}", index + 1),
            format!("{} at {}{modifier}", mission.mission_type, mission.node),
            Tone::Dim,
        ));
    }
}

fn rotations(state: &Worldstate, now: i64, sections: &mut Vec<SectionData>) {
    let mut rows = Vec::new();
    if let Some(sortie) = &state.sortie {
        sortie_rows("SORTIE", sortie, now, &mut rows);
    }
    if let Some(hunt) = &state.archon_hunt {
        sortie_rows("ARCHON HUNT", hunt, now, &mut rows);
    }
    for archimedea in &state.archimedea {
        if let Some(time) = timing(archimedea.window, now) {
            rows.push(stat(archimedea.kind.label(), time, Tone::Plain));
        }
    }
    push_section(sections, "ROTATIONS", rows);

    let mut rows = Vec::new();
    if let Some(wave) = &state.nightwave
        && let Some(time) = timing(wave.window, now)
    {
        rows.push(stat(
            "SEASON",
            format!("{} · {time}", wave.name),
            Tone::Plain,
        ));
        for challenge in &wave.challenges {
            if let Some(time) = timing(challenge.window, now) {
                let kind = match challenge.kind {
                    ChallengeKind::Daily => "DAILY",
                    ChallengeKind::Weekly => "WEEKLY",
                    ChallengeKind::Elite => "ELITE WEEKLY",
                };
                rows.push(stat(
                    kind,
                    format!("{} · {time}", challenge.name),
                    Tone::Dim,
                ));
            }
        }
    }
    push_section(sections, "NIGHTWAVE", rows);
}

fn offers(state: &Worldstate, now: i64, sections: &mut Vec<SectionData>) {
    let rows = state
        .daily_deals
        .iter()
        .filter_map(|deal| {
            timing(deal.window, now).map(|time| {
                stat(
                    "DARVO",
                    format!("{} · {} platinum · {time}", deal.item, deal.sale_price),
                    Tone::Plain,
                )
            })
        })
        .collect();
    push_section(sections, "DAILY DEALS", rows);

    let rows = state
        .alerts
        .iter()
        .filter_map(|alert| {
            timing(alert.window, now).map(|time| {
                stat(
                    "ALERT",
                    format!(
                        "{} {} at {} · {} · {time}",
                        alert.faction,
                        alert.mission_type,
                        alert.node,
                        reward_text(&alert.reward)
                    ),
                    Tone::Plain,
                )
            })
        })
        .collect();
    push_section(sections, "ALERTS", rows);
}

fn reset(label: &str, remaining: i64) -> Stat {
    let clock = duration(remaining);
    let mut row = stat(label, format!("in {clock}"), Tone::Plain);
    row.clock = clock.into();
    row
}

pub(crate) fn node_label(node: &str) -> String {
    let Some(info) = runtime::worldstate::data::names::node_info(node) else {
        return node.to_owned();
    };
    if info.kind.is_empty() {
        info.value.clone()
    } else {
        format!("{} · {}", info.value, info.kind)
    }
}

fn current_arbitration(
    arbitration: &runtime::arbitrations::ArbitrationSlice,
    now: u64,
) -> SectionData {
    let seconds = i64::try_from(now).unwrap_or(i64::MAX);
    let current = arbitration.schedule.as_ref().and_then(|schedule| {
        schedule
            .current(seconds)
            .map(|index| &schedule.rotations[index])
    });
    let mut current_row = if let Some(rotation) = current {
        let node = node_label(&rotation.node);
        let tier = arbitration.tiers.as_ref().map_or("Tier unknown", |tiers| {
            tiers
                .nodes
                .get(&rotation.node)
                .map_or("Unrated", String::as_str)
        });
        let remaining = (rotation.start + runtime::arbitrations::HOUR - seconds).max(0);
        let mut row = stat("CURRENT", format!("{node} · {tier}"), Tone::Plain);
        row.clock = format!("{}m", (remaining + 59) / 60).into();
        row.detail = node.into();
        row.arbitration_tier = tier.into();
        row
    } else {
        stat(
            "CURRENT",
            "Schedule unavailable or outside coverage",
            Tone::Dim,
        )
    };
    if arbitration.schedule_error.is_some() && current.is_some() {
        current_row.detail = format!("{} · retained schedule", current_row.detail).into();
    }
    section("ARBITRATION", vec![current_row])
}

fn worldstate_stale(slice: &WorldstateSlice, now: i64) -> bool {
    super::freshness::worldstate_stale(
        slice
            .fetched_at_ms
            .and_then(|at| u64::try_from(at / 1_000).ok()),
        u64::try_from(now / 1_000).unwrap_or(0),
    )
}

fn worldstate_source(slice: &WorldstateSlice, now: i64) -> String {
    let state = slice.state.as_deref();
    let status = match (state, slice.status.last_error.as_deref()) {
        (None, Some(_)) => "unavailable after a refresh failure",
        (None, None) => "unavailable or still loading",
        (Some(_), Some(_)) => "refresh failed; showing retained data",
        (Some(_), None) if !slice.status.refreshed => "cached",
        (Some(_), None) if worldstate_stale(slice, now) => "stale; showing last-known data",
        (Some(_), None) => "live",
    };
    let fetch_age = match (state, slice.fetched_at_ms) {
        (Some(_), Some(at)) => Some(format!(
            "Fetched {} ago",
            runtime::presentation::age(
                u64::try_from(now.max(0) / 1_000).unwrap_or(0),
                u64::try_from(at.max(0) / 1_000).unwrap_or(0),
            )
        )),
        (Some(_), None) => Some("Fetch time unavailable".into()),
        (None, _) => None,
    };
    let mut source = format!("Worldstate · api.warframe.com · {status}");
    if let Some(fetch_age) = fetch_age {
        source.push_str(&format!(" · {fetch_age}"));
    }
    if let Some(error) = &slice.status.last_error {
        source.push_str(&format!(" · {error}"));
    }
    if let Some(state) = state
        && state.skipped > 0
    {
        source.push_str(&format!(" · {} entries could not be read", state.skipped));
    }
    source
}

pub(super) fn page_timers(
    slice: &WorldstateSlice,
    arbitration: &runtime::arbitrations::ArbitrationSlice,
    collection: &runtime::collection::CollectionSlice,
    mastery: &runtime::slices::MasterySlice,
    context: &ViewContext,
) -> PageData {
    let now = i64::try_from(context.now)
        .unwrap_or(i64::MAX / 1_000)
        .saturating_mul(1_000);
    let state = slice.state.as_deref();
    let source = worldstate_source(slice, now);
    let mut sections = Vec::new();
    let bounty = state.and_then(|s| s.bounty_end_ms);
    let changes = imminent::changes(state, arbitration, now);
    let mut cycle_rows: Vec<_> = cycles::all(now, bounty)
        .iter()
        .enumerate()
        .map(|(index, cycle)| {
            let clock = duration(cycle.remaining_ms(now));
            let mut row = stat(
                cycle.kind.label(),
                format!("{} · {} until {}", cycle.phase, clock, cycle.next),
                Tone::Plain,
            );
            row.clock = clock.into();
            row.detail = format!("{} · next {}", cycle.phase, cycle.next).into();
            row.phase_icon = phase_icon(cycle.phase).into();
            row.reminder_identity =
                imminent::identity_for(&changes, crate::TimerSection::Cycles, index as i32, -1)
                    .into();
            row
        })
        .collect();
    if bounty.is_none() {
        cycle_rows.push(stat(
            "OTHER CYCLES",
            "Cetus, Cambion Drift and Zariman require worldstate data",
            Tone::Dim,
        ));
    }
    sections.push(section("CYCLES", cycle_rows));
    let mut resets = [
        reset("DAILY · 00:00 UTC", cycles::next_daily_reset(now) - now),
        reset(
            "WEEKLY · MONDAY 00:00 UTC",
            cycles::next_weekly_reset(now) - now,
        ),
    ];
    for (index, row) in resets.iter_mut().enumerate() {
        row.reminder_identity =
            imminent::identity_for(&changes, crate::TimerSection::Resets, index as i32, -1).into();
    }
    sections.push(section("RESETS", resets.into()));
    if let Some(state) = state {
        let unverified = slice.status.last_error.is_some()
            || !slice.status.refreshed
            || worldstate_stale(slice, now);
        rotations(state, now, &mut sections);
        offers(state, now, &mut sections);
        sections.extend(activities::sections(
            state, now, unverified, collection, mastery,
        ));
        if let Some(circuit) = circuit::section(state, now, collection) {
            sections.push(circuit);
        }
    }
    circuit::traders(state, now, &mut sections);
    sections.push(current_arbitration(arbitration, context.now));
    let has_circuit = sections.iter().any(|section| section.title == "CIRCUIT");
    // The dashboard distributes sections round-robin. Start the longer cards in
    // separate columns and keep this order independent of countdown values.
    sections.sort_by_key(|section| match section.title.as_str() {
        "CYCLES" => 0,
        "ARBITRATION" => 1,
        "INVASIONS" => 2,
        "VOID FISSURES" => 3,
        "RESETS" => 4,
        "CIRCUIT" => 5,
        "NIGHTWAVE" if !has_circuit => 5,
        "ROTATIONS" => 6,
        "NIGHTWAVE" => 7,
        "ALERTS" if !has_circuit => 7,
        "ALERTS" => 8,
        "TRADERS" => 9,
        "DAILY DEALS" => 10,
        _ => 11,
    });
    let mut next = imminent::next_from(changes, now);
    let section_name = match next.section {
        crate::TimerSection::Cycles => "CYCLES",
        crate::TimerSection::Arbitration => "ARBITRATION",
        crate::TimerSection::Resets => "RESETS",
        crate::TimerSection::Rotations => "ROTATIONS",
        crate::TimerSection::Circuit => "CIRCUIT",
        crate::TimerSection::Traders => "TRADERS",
        crate::TimerSection::Nightwave => "NIGHTWAVE",
        crate::TimerSection::DailyDeals => "DAILY DEALS",
        crate::TimerSection::Alerts => "ALERTS",
        crate::TimerSection::Fissures => "VOID FISSURES",
    };
    next.section_index = sections
        .iter()
        .position(|section| section.title == section_name)
        .map_or(-1, |index| index as i32);
    next.identity = format!("{}|{}", next.identity, next.section_index).into();
    let mut data = page_data(
        Page::Timers,
        context,
        &source,
        String::new(),
        vec![],
        sections,
    );
    data.timer_next = next;
    data
}
