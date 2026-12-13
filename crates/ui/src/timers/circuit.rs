//! Weekly Circuit choices and the projected Steel Path Honors offer.

use runtime::worldstate::data::{Worldstate, cycles, names};

use super::{SectionData, Tone, duration, push_section, stat, timing};
use crate::view::{model, section as dashboard_section};

fn name(raw: &str) -> String {
    match raw {
        "AckAndBrunt" => "Ack & Brunt".into(),
        _ => names::humanize(raw),
    }
}

pub(super) fn section(state: &Worldstate, now: i64) -> Option<SectionData> {
    let circuit = state.circuit.as_ref()?;
    let time = timing(circuit.window, now)?;
    let normal: Vec<_> = circuit.warframes.iter().map(|value| name(value)).collect();
    let steel: Vec<_> = circuit.weapons.iter().map(|value| name(value)).collect();
    let rows = vec![
        stat("NORMAL", normal.join(", "), Tone::Plain),
        stat("STEEL PATH", steel.join(", "), Tone::Plain),
    ];
    let reward = |name: String| crate::CircuitReward {
        name: name.into(),
        ..Default::default()
    };
    Some(SectionData {
        circuit_clock: time.into(),
        circuit_normal: model(normal.into_iter().map(&reward).collect()),
        circuit_steel: model(steel.into_iter().map(reward).collect()),
        ..dashboard_section("CIRCUIT", rows)
    })
}

pub(super) fn traders(state: Option<&Worldstate>, now: i64, sections: &mut Vec<SectionData>) {
    let mut rows = Vec::new();
    if let Some(state) = state {
        for (trader, label) in [
            (&state.baro, "BARO"),
            (&state.resurgence, "PRIME RESURGENCE"),
        ] {
            if let Some(trader) = trader
                && let Some(time) = timing(trader.window, now)
            {
                let items = if trader.item_count > 0 && trader.window.is_active(now) {
                    format!(" · {} items", trader.item_count)
                } else {
                    String::new()
                };
                rows.push(stat(
                    label,
                    format!("{} at {} · {time}{items}", trader.name, trader.location),
                    Tone::Plain,
                ));
            }
        }
    }
    if let Some(offer) = cycles::steel_path_offer(now) {
        let remaining = duration(cycles::next_weekly_reset(now) - now);
        rows.push(stat(
            "TESHIN",
            format!(
                "{} · {} Steel Essence · resets in {remaining} · rotation estimate",
                offer.item, offer.steel_essence
            ),
            Tone::Plain,
        ));
    }
    push_section(sections, "TRADERS", rows);
}
