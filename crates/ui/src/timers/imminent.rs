use runtime::arbitrations::{ArbitrationSlice, HOUR};
use runtime::worldstate::data::{Window, Worldstate, cycles};

use crate::{TimerNext, TimerSection};

struct Change {
    at: i64,
    section: TimerSection,
    row: i32,
    tab: i32,
    label: String,
    source: String,
}

fn window(
    changes: &mut Vec<Change>,
    now: i64,
    window: Window,
    section: TimerSection,
    row: i32,
    name: String,
    source: String,
) -> bool {
    if window.activation_ms >= window.expiry_ms || window.expiry_ms <= now {
        return false;
    }
    let (at, verb) = if now < window.activation_ms {
        (window.activation_ms, "starts")
    } else {
        (window.expiry_ms, "ends")
    };
    changes.push(Change {
        at,
        section,
        row,
        tab: -1,
        label: format!("{name} {verb}"),
        source,
    });
    true
}

fn add_basics(
    changes: &mut Vec<Change>,
    state: Option<&Worldstate>,
    arbitration: &ArbitrationSlice,
    now: i64,
) {
    for (row, cycle) in cycles::all(now, state.and_then(|s| s.bounty_end_ms))
        .iter()
        .enumerate()
    {
        changes.push(Change {
            at: cycle.expiry_ms,
            section: TimerSection::Cycles,
            row: row as i32,
            tab: -1,
            label: format!("{} → {}", cycle.kind.label(), cycle.next),
            source: format!("{cycle:?}"),
        });
    }
    for (row, (name, at)) in [
        ("Daily reset", cycles::next_daily_reset(now)),
        ("Weekly reset", cycles::next_weekly_reset(now)),
    ]
    .into_iter()
    .enumerate()
    {
        changes.push(Change {
            at,
            section: TimerSection::Resets,
            row: row as i32,
            tab: -1,
            label: name.into(),
            source: name.into(),
        });
    }
    if let Some(schedule) = &arbitration.schedule
        && let Some(index) = schedule.current(now.div_euclid(1_000))
    {
        changes.push(Change {
            at: schedule.rotations[index]
                .start
                .saturating_add(HOUR)
                .saturating_mul(1_000),
            section: TimerSection::Arbitration,
            row: 0,
            tab: -1,
            label: "Arbitration changes".into(),
            source: format!("{:?}", schedule.rotations[index]),
        });
    }
}

fn add_rotations(changes: &mut Vec<Change>, state: &Worldstate, now: i64) {
    let mut row = 0;
    for (entry, name) in [
        (&state.sortie, "Sortie"),
        (&state.archon_hunt, "Archon Hunt"),
    ] {
        if let Some(entry) = entry
            && window(
                changes,
                now,
                entry.window,
                TimerSection::Rotations,
                row,
                name.into(),
                format!("{entry:?}"),
            )
        {
            row += 1 + entry.missions.len() as i32;
        }
    }
    if let Some(entry) = &state.circuit
        && window(
            changes,
            now,
            entry.window,
            TimerSection::Rotations,
            row,
            "Circuit".into(),
            format!("{entry:?}"),
        )
    {
        row += 1;
    }
    for entry in &state.archimedea {
        if window(
            changes,
            now,
            entry.window,
            TimerSection::Rotations,
            row,
            entry.kind.label().into(),
            format!("{entry:?}"),
        ) {
            row += 1;
        }
    }
    let mut row = 0;
    for (entry, name) in [
        (&state.baro, "Baro"),
        (&state.resurgence, "Prime Resurgence"),
    ] {
        if let Some(entry) = entry
            && window(
                changes,
                now,
                entry.window,
                TimerSection::Traders,
                row,
                name.into(),
                format!("{entry:?}"),
            )
        {
            row += 1;
        }
    }
}

fn add_activities(changes: &mut Vec<Change>, state: &Worldstate, now: i64) {
    if let Some(wave) = &state.nightwave
        && window(
            changes,
            now,
            wave.window,
            TimerSection::Nightwave,
            0,
            "Nightwave season".into(),
            format!("{wave:?}"),
        )
    {
        let mut row = 1;
        for entry in &wave.challenges {
            if window(
                changes,
                now,
                entry.window,
                TimerSection::Nightwave,
                row,
                format!("Nightwave: {}", entry.name),
                format!("{entry:?}"),
            ) {
                row += 1;
            }
        }
    }
    let mut row = 0;
    for entry in &state.daily_deals {
        if window(
            changes,
            now,
            entry.window,
            TimerSection::DailyDeals,
            row,
            format!("Darvo: {}", entry.item),
            format!("{entry:?}"),
        ) {
            row += 1;
        }
    }
    let mut row = 0;
    for entry in &state.alerts {
        if window(
            changes,
            now,
            entry.window,
            TimerSection::Alerts,
            row,
            format!("Alert: {}", entry.node),
            format!("{entry:?}"),
        ) {
            row += 1;
        }
    }
    let mut rows = [0, 0, 0];
    for entry in &state.fissures {
        if entry.window.is_active(now) && entry.window.activation_ms < entry.window.expiry_ms {
            let tab = if entry.storm {
                2
            } else if entry.hard {
                1
            } else {
                0
            };
            changes.push(Change {
                at: entry.window.expiry_ms,
                section: TimerSection::Fissures,
                row: rows[tab],
                tab: tab as i32,
                source: format!("{entry:?}"),
                label: format!(
                    "{} fissure at {} ends",
                    if entry.tier.is_empty() {
                        "Unknown tier"
                    } else {
                        &entry.tier
                    },
                    entry.node
                ),
            });
            rows[tab] += 1;
        }
    }
}

pub(super) fn next(
    state: Option<&Worldstate>,
    arbitration: &ArbitrationSlice,
    now: i64,
) -> TimerNext {
    let mut changes = Vec::new();
    add_basics(&mut changes, state, arbitration, now);
    if let Some(state) = state {
        add_rotations(&mut changes, state, now);
        add_activities(&mut changes, state, now);
    }
    changes.sort_by_key(|entry| entry.at);
    let Some(first) = changes.first() else {
        return TimerNext::default();
    };
    let simultaneous = changes
        .iter()
        .skip(1)
        .take_while(|entry| entry.at == first.at)
        .count();
    let remaining = runtime::presentation::countdown(
        first.at - now,
        runtime::presentation::CountdownStyle::Seconds,
    );
    let suffix = if simultaneous == 0 {
        String::new()
    } else {
        format!(" · +{simultaneous} simultaneous")
    };
    TimerNext {
        text: format!("Next: {} in {remaining}{suffix}", first.label).into(),
        identity: format!(
            "{:?}|{}|{}|{}|{}|{}",
            first.section, first.at, first.row, first.tab, first.label, first.source
        )
        .into(),
        section: first.section,
        section_index: -1,
        tab: first.tab,
        row: first.row,
    }
}
