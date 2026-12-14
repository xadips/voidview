use runtime::worldstate::data::Worldstate;

use super::super::{SectionData, Tone, model, section, stat};
use crate::{FissureCard, InvasionCard};

fn known(value: &str) -> &str {
    if value.trim().is_empty() {
        "Unknown"
    } else {
        value
    }
}

pub(super) fn sections(state: &Worldstate, now: i64, unverified: bool) -> [SectionData; 2] {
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

    let invasions = state
        .invasions
        .iter()
        .filter(|i| !i.completed && i.activation_ms <= now)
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
            let reward = |side: &runtime::worldstate::data::InvasionSide| {
                runtime::presentation::reward_text(&side.reward, "credits", "No listed reward")
            };
            InvasionCard {
                node: known(&i.node).into(),
                attacker: known(&i.attacker.faction).into(),
                defender: known(&i.defender.faction).into(),
                attacker_reward: reward(&i.attacker).into(),
                defender_reward: reward(&i.defender).into(),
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
    let mut invasion_section = section("INVASIONS", notice());
    invasion_section.invasions = model(invasions);
    [fissures, invasion_section]
}
