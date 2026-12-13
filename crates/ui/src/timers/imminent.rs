use runtime::arbitrations::{ArbitrationSlice, HOUR};
use runtime::worldstate::data::{Window, Worldstate, cycles};

use crate::{TimerNext, TimerSection};

pub(crate) struct Change {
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
    if let Some(entry) = &state.circuit {
        window(
            changes,
            now,
            entry.window,
            TimerSection::Circuit,
            0,
            "Circuit".into(),
            format!("{entry:?}"),
        );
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

fn semantic_identity(change: &Change) -> String {
    format!(
        "{:?}|{}|{}|{}|{}",
        change.section, change.at, change.tab, change.label, change.source
    )
}

pub(crate) fn changes(
    state: Option<&Worldstate>,
    arbitration: &ArbitrationSlice,
    now: i64,
) -> Vec<Change> {
    let mut changes = Vec::new();
    add_basics(&mut changes, state, arbitration, now);
    if let Some(state) = state {
        add_rotations(&mut changes, state, now);
        add_activities(&mut changes, state, now);
    }
    changes
}

pub(crate) fn identity_for(
    changes: &[Change],
    section: TimerSection,
    row: i32,
    tab: i32,
) -> String {
    changes
        .iter()
        .find(|change| change.section == section && change.row == row && change.tab == tab)
        .map_or_else(String::new, semantic_identity)
}

pub(crate) fn has_identity(changes: &[Change], identity: &str) -> bool {
    changes
        .iter()
        .any(|change| semantic_identity(change) == identity)
}

pub(crate) fn target(changes: &[Change], identity: &str) -> Option<TimerNext> {
    changes
        .iter()
        .find(|change| semantic_identity(change) == identity)
        .map(|change| TimerNext {
            reminder_identity: identity.into(),
            due: change.at.to_string().into(),
            label: change.label.clone().into(),
            ..Default::default()
        })
}

#[cfg(test)]
pub(crate) fn contains(
    state: Option<&Worldstate>,
    arbitration: &ArbitrationSlice,
    now: i64,
    identity: &str,
) -> bool {
    changes(state, arbitration, now)
        .iter()
        .any(|change| semantic_identity(change) == identity)
}

#[cfg(test)]
pub(super) fn next(
    state: Option<&Worldstate>,
    arbitration: &ArbitrationSlice,
    now: i64,
) -> TimerNext {
    next_from(changes(state, arbitration, now), now)
}

pub(super) fn next_from(mut changes: Vec<Change>, now: i64) -> TimerNext {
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
        reminder_identity: semantic_identity(first).into(),
        due: first.at.to_string().into(),
        label: first.label.clone().into(),
        section: first.section,
        section_index: -1,
        tab: first.tab,
        row: first.row,
    }
}

#[cfg(test)]
mod reminder_tests {
    use super::*;
    use runtime::worldstate::data::{Alert, Reward};

    fn alert(node: &str, expiry_ms: i64) -> Alert {
        Alert {
            window: Window {
                activation_ms: 0,
                expiry_ms,
            },
            node: node.into(),
            mission_type: String::new(),
            faction: String::new(),
            min_level: 0,
            max_level: 0,
            reward: Reward::default(),
        }
    }

    #[test]
    fn original_event_survives_earlier_event_and_row_reorder() {
        let mut state = Worldstate::default();
        state.alerts.push(alert("original", 20_000));
        let arbitration = ArbitrationSlice::default();
        let original = next(Some(&state), &arbitration, 1_000);
        assert_eq!(original.label.as_str(), "Alert: original ends");
        state.alerts.insert(0, alert("earlier", 10_000));
        assert_ne!(
            next(Some(&state), &arbitration, 1_000).reminder_identity,
            original.reminder_identity
        );
        assert!(contains(
            Some(&state),
            &arbitration,
            1_000,
            original.reminder_identity.as_str()
        ));
        state.alerts.remove(1);
        assert!(!contains(
            Some(&state),
            &arbitration,
            1_000,
            original.reminder_identity.as_str()
        ));
    }
}
