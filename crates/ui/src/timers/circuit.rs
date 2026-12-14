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

fn adapter_key(name: &str) -> String {
    name.replace('&', "and")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn weapon_family(name: &str) -> &str {
    let without_prefix = [
        "Prisma ", "Kuva ", "Tenet ", "Sancti ", "Synoid ", "Telos ", "Vaykor ", "Secura ",
        "Rakta ", "MK1-", "Mk1-",
    ]
    .into_iter()
    .find_map(|prefix| name.strip_prefix(prefix))
    .unwrap_or(name);
    [" Prime", " Vandal", " Wraith", " Prisma", " Mk1", " MK1"]
        .into_iter()
        .find_map(|suffix| without_prefix.strip_suffix(suffix))
        .unwrap_or(without_prefix)
}

pub(super) fn section(
    state: &Worldstate,
    now: i64,
    collection: &runtime::collection::CollectionSlice,
) -> Option<SectionData> {
    use runtime::collection::Category;
    use warframe_acquisition::mastery_rank;

    let circuit = state.circuit.as_ref()?;
    let time = timing(circuit.window, now)?;
    let normal: Vec<_> = circuit.warframes.iter().map(|value| name(value)).collect();
    let steel: Vec<_> = circuit.weapons.iter().map(|value| name(value)).collect();
    let rows = vec![
        stat("NORMAL", normal.join(", "), Tone::Plain),
        stat("STEEL PATH", steel.join(", "), Tone::Plain),
    ];
    let mut normal_rewards: Vec<_> = normal
        .into_iter()
        .map(|name| crate::CircuitReward {
            name: name.into(),
            ..Default::default()
        })
        .collect();
    let mut steel_rewards: Vec<_> = steel
        .into_iter()
        .map(|name| crate::CircuitReward {
            name: name.into(),
            ..Default::default()
        })
        .collect();
    if let Some(holdings) = collection
        .mastery_helper_holdings
        .as_ref()
        .or(collection.saved_mastery_helper_holdings.as_ref())
    {
        // Adapter inventory uses the weapon name in the unlocker's canonical path.
        for row in holdings.rows.iter().filter(|row| row.quantity > 0) {
            let path = row.catalog_path();
            let adapter = path
                .strip_prefix("/Lotus/Types/Items/MiscItems/IncarnonAdapters/")
                .and_then(|path| path.split_once('/'))
                .filter(|(slot, _)| matches!(*slot, "Primary" | "Secondary" | "Melee"))
                .and_then(|(_, item)| item.strip_suffix("IncarnonUnlocker"));
            if let Some(adapter) = adapter {
                let key = adapter_key(adapter);
                for reward in &mut steel_rewards {
                    if key == adapter_key(&reward.name) {
                        reward.owned = true;
                    }
                }
            }
        }
        if let Some(catalog) = collection.overlay_data.catalog.as_ref() {
            let mut frames = vec![None; normal_rewards.len()];
            let mut ambiguous = vec![false; normal_rewards.len()];
            for row in holdings.rows.iter() {
                let path = row.catalog_path();
                let Some(item) = catalog.resolve(path) else {
                    continue;
                };
                if item.category() == Some(Category::Frame)
                    && item.inventory_suit()
                    && item.masterable()
                {
                    for (index, reward) in normal_rewards.iter().enumerate() {
                        if item.name() == reward.name.as_str() {
                            if frames[index].is_some_and(|existing| existing != path) {
                                ambiguous[index] = true;
                            } else {
                                frames[index] = Some(path);
                            }
                        }
                    }
                }
                if row.quantity > 0
                    && item.category() == Some(Category::Weapon)
                    && holdings.facts.incarnon_installed(path)
                {
                    for reward in &mut steel_rewards {
                        if weapon_family(item.name()) == reward.name.as_str() {
                            reward.installed = true;
                        }
                    }
                }
            }
            for (index, reward) in normal_rewards.iter_mut().enumerate() {
                if !ambiguous[index]
                    && let Some(path) = frames[index]
                    && let Some(item) = catalog.resolve(path)
                {
                    reward.owned = holdings
                        .rows
                        .iter()
                        .any(|row| row.catalog_path() == path && row.quantity > 0);
                    reward.mastered = holdings.facts.xp_complete()
                        && mastery_rank(Category::Frame, holdings.facts.xp(path), item.max_rank())
                            .is_some_and(|rank| rank >= item.max_rank());
                }
            }
        }
    }
    // Reserve the same number of badge lines within each rotation, but avoid
    // leaving blank space when no reward has personal evidence.
    for rewards in [&mut normal_rewards, &mut steel_rewards] {
        let lines = rewards
            .iter()
            .map(|reward| i32::from(reward.owned) + i32::from(reward.mastered || reward.installed))
            .max()
            .unwrap_or(0);
        for reward in rewards {
            reward.status_lines = lines;
        }
    }
    Some(SectionData {
        circuit_clock: time.into(),
        circuit_normal: model(normal_rewards),
        circuit_steel: model(steel_rewards),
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
        let price = format!("{} Steel Essence", offer.steel_essence);
        let remaining = duration(cycles::next_weekly_reset(now) - now);
        let reset = format!("Resets in {remaining} · rotation estimate");
        rows.push(stat(
            "TESHIN",
            format!("{} · {price} · {reset}", offer.item),
            Tone::Plain,
        ));
        let mut section = dashboard_section("TRADERS", rows);
        section.teshin_price = price.into();
        section.teshin_reset = reset.into();
        section.teshin_art = model(vec![crate::CircuitReward {
            name: offer.item.into(),
            ..Default::default()
        }]);
        sections.push(section);
    } else {
        push_section(sections, "TRADERS", rows);
    }
}
