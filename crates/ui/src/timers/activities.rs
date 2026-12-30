use std::collections::BTreeMap;

use runtime::mastery_helper::wanted::{Want, WeaponPart, weapon_parts};
use runtime::worldstate::data::{Invasion, InvasionSide, Worldstate, names};
use runtime::{collection::CollectionSlice, slices::MasterySlice};

use super::super::{SectionData, Tone, model, section, stat};
use crate::{FissureCard, InvasionCard, RewardValue};

fn known(value: &str) -> &str {
    if value.trim().is_empty() {
        "Unknown"
    } else {
        value
    }
}

/// A side's reward text, naming weapon parts by their weapon and marking the missing ones.
fn invasion_reward(
    side: &InvasionSide,
    parts: &BTreeMap<&str, WeaponPart>,
) -> (String, RewardValue) {
    let mut reward = side.reward.clone();
    let mut value = RewardValue::Ordinary;
    for (item, path) in reward.items.iter_mut().zip(&reward.item_paths) {
        let Some(part) = parts.get(path.as_str()) else {
            continue;
        };
        *item = item.replacen(&names::humanize(path), &part.name, 1);
        if part.want == Want::Needed {
            item.push_str(" (missing)");
            value = RewardValue::Needed;
        } else if value == RewardValue::Ordinary {
            value = RewardValue::WeaponPart;
        }
    }
    let text = runtime::presentation::reward_text(&reward, "credits", "No listed reward");
    (text, value)
}

pub(super) fn sections(
    state: &Worldstate,
    now: i64,
    unverified: bool,
    collection: &CollectionSlice,
    mastery: &MasterySlice,
) -> [SectionData; 2] {
    let mut normal = Vec::new();
    let mut steel = Vec::new();
    let mut storms = Vec::new();
    for fissure in &state.fissures {
        if !fissure.window.is_active(now)
            || fissure.window.activation_ms >= fissure.window.expiry_ms
        {
            continue;
        }
        let tier = match fissure.tier_num {
            1 => "Lith",
            2 => "Meso",
            3 => "Neo",
            4 => "Axi",
            5 => "Requiem",
            6 => "Omnia",
            _ => {
                if fissure.tier.trim().is_empty() {
                    "Unknown tier"
                } else {
                    fissure.tier.trim()
                }
            }
        };
        let card = FissureCard {
            tier: tier.into(),
            storm_steel_path: fissure.storm && fissure.hard,
            tier_number: if (1..=6).contains(&fissure.tier_num) {
                i32::from(fissure.tier_num)
            } else {
                0
            },
            mission: known(&fissure.mission_type).into(),
            node: known(&fissure.node).into(),
            faction: known(&fissure.enemy).into(),
            remaining: runtime::presentation::countdown(
                fissure.window.expiry_ms - now,
                runtime::presentation::CountdownStyle::Seconds,
            )
            .into(),
        };
        if fissure.storm {
            storms.push(card);
        } else if fissure.hard {
            steel.push(card);
        } else {
            normal.push(card);
        }
    }
    let notice = || {
        if unverified {
            vec![stat(
                "STATUS",
                "Last known data · current activity unverified",
                Tone::Gold,
            )]
        } else {
            vec![]
        }
    };
    let mut fissures = section("VOID FISSURES", notice());
    fissures.fissures_normal = model(normal);
    fissures.fissures_steel = model(steel);
    fissures.fissures_storm = model(storms);

    let mut invasion_section = section("INVASIONS", notice());
    invasion_section.invasions = model(invasion_cards(state, now, collection, mastery));
    [fissures, invasion_section]
}

fn invasion_cards(
    state: &Worldstate,
    now: i64,
    collection: &CollectionSlice,
    mastery: &MasterySlice,
) -> Vec<InvasionCard> {
    let active = |i: &&Invasion| !i.completed && i.activation_ms <= now;
    let parts = collection
        .overlay_data
        .catalog
        .as_deref()
        .map_or_else(BTreeMap::new, |catalog| {
            weapon_parts(
                state
                    .invasions
                    .iter()
                    .filter(active)
                    .flat_map(|i| [&i.attacker, &i.defender])
                    .flat_map(|side| side.reward.item_paths.iter().map(String::as_str)),
                mastery,
                catalog,
                crate::collection::helper_holdings(collection),
                collection
                    .craft_catalog
                    .as_ref()
                    .map(|read| read.index.as_ref()),
            )
        });
    let mut invasions: Vec<_> = state
        .invasions
        .iter()
        .filter(active)
        .map(|i| {
            let progress_known = i.goal > 0 && i.completion_percent.is_finite();
            let percent = if i.vs_infestation {
                100.0 - i.completion_percent
            } else {
                i.completion_percent
            }
            .clamp(0.0, 100.0);
            let label = if progress_known {
                format!(
                    "{} · {percent:.0}%",
                    if i.vs_infestation {
                        "Defender progress"
                    } else {
                        "Attacker share"
                    }
                )
            } else {
                "Progress unavailable".into()
            };
            let (attacker_reward, attacker_value) = invasion_reward(&i.attacker, &parts);
            let (defender_reward, defender_value) = invasion_reward(&i.defender, &parts);
            InvasionCard {
                node: known(&i.node).into(),
                attacker: known(&i.attacker.faction).into(),
                defender: known(&i.defender.faction).into(),
                attacker_reward: attacker_reward.into(),
                attacker_value,
                defender_reward: defender_reward.into(),
                defender_value,
                progress: if progress_known {
                    (percent / 100.0) as f32
                } else {
                    0.0
                },
                progress_label: label.into(),
                progress_known,
            }
        })
        .collect();
    // The collapsed section shows only the first cards.
    invasions.sort_by_key(|card| {
        ![card.attacker_value, card.defender_value].contains(&RewardValue::Needed)
    });
    invasions
}
