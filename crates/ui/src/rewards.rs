//! Desktop Rewards projections from published, ephemeral observations.
use runtime::kiosk_poller::{KioskSlice, KioskState};
use runtime::reward_session::{CardSource, PreReadStage, RewardPhase, RewardSlice};
use runtime::{BackendHealth, HealthState, Slices};

use crate::{RewardsAction, Stat};

use super::{
    GameStatus, ModelCheck, Page, PageData, SectionData, Tone, ViewContext, capture_stat,
    game_status, health_stat, model_stat, page_data, section, stat,
};

pub(super) fn page_rewards(slices: &Slices, context: &ViewContext) -> PageData {
    let setup = &slices.setup;
    let h = &slices.health;
    let game = game_status(setup, h);
    let figures = vec![stat(
        "GAME",
        game.label(),
        if game == GameStatus::Running {
            Tone::Bright
        } else {
            Tone::Dim
        },
    )];
    if !setup.mode.policy().capture_screen {
        let mut data = page_data(
            Page::Rewards,
            context,
            "Browse the public relic catalogue to see possible drops. Live reward and Ducat Kiosk reads require Overlay or Full access.",
            String::new(),
            figures,
            Vec::new(),
        );
        data.rewards_action = RewardsAction::BrowseRelics;
        data.secondary_action = "Open Settings".into();
        return data;
    }

    let reward = &slices.reward;
    let kiosk = &slices.kiosk;
    let solo = reward.phase == RewardPhase::Unread
        && reward
            .read_progress
            .as_ref()
            .is_some_and(|progress| progress.snapshot().stage == PreReadStage::Solo);
    let kiosk_needs_read =
        kiosk.state == KioskState::Open && kiosk.cells.is_empty() && kiosk.basket.is_empty();
    let kiosk_needs_retry = kiosk_needs_read && reward.cards.is_empty();
    let reward_needs_read = matches!(reward.phase, RewardPhase::Armed | RewardPhase::Unread)
        && !solo
        && kiosk.state == KioskState::Closed;
    let mut sections = Vec::new();
    sections.extend(reward_choices(
        reward,
        solo,
        kiosk.state == KioskState::Closed,
    ));
    append_kiosk_sections(&mut sections, kiosk, kiosk_needs_read);
    let (note, action) = if !sections.is_empty() && !reward_needs_read && !kiosk_needs_retry {
        (String::new(), RewardsAction::None)
    } else {
        rewards_scan_action(slices, context, game, reward_needs_read, kiosk_needs_retry)
    };

    sections.push(rewards_reader_details(slices, context));
    let mut data = page_data(
        Page::Rewards,
        context,
        &note,
        String::new(),
        figures,
        sections,
    );
    data.rewards_action = action;
    if action == RewardsAction::OpenDiagnostics {
        data.secondary_action = "Browse relics".into();
    }
    data
}

fn reward_choices(reward: &RewardSlice, solo: bool, kiosk_closed: bool) -> Option<SectionData> {
    let phase = match reward.phase {
        RewardPhase::Idle => return None,
        RewardPhase::Armed if !kiosk_closed => return None,
        RewardPhase::Armed => "Relics loaded. Waiting for the reward screen.",
        RewardPhase::Reading => "Reading the reward choices…",
        RewardPhase::Resolved => "Rewards read",
        RewardPhase::Unread if solo => "There is one choice on this solo reward screen.",
        RewardPhase::Unread => "Rewards could not be read. See the reader details.",
    };

    let mut rewards = Vec::new();
    if reward.cards.is_empty() {
        rewards.push(stat("STATUS", phase, Tone::Plain));
    }
    if let Some(local) = &reward.local_reward
        && !reward.cards.iter().any(|card| card.is_local)
    {
        rewards.push(stat("YOUR REWARD", local.clone(), Tone::Gold));
    }
    for (i, card) in reward.cards.iter().enumerate() {
        let label = if card.is_local {
            format!("Choice {} · Yours", i + 1)
        } else {
            format!("Choice {}", i + 1)
        };
        let mut row = stat(
            &label,
            card.name.clone(),
            if card.is_local {
                Tone::Gold
            } else {
                Tone::Bright
            },
        );
        row.detail = match card.source {
            CardSource::Log => "Named in the game log".into(),
            CardSource::Ocr => {
                format!("Screen read · {:.0}% match", card.confidence * 100.0).into()
            }
        };
        rewards.push(row);
    }
    Some(section("Reward choices", rewards))
}

fn append_kiosk_sections(
    sections: &mut Vec<SectionData>,
    kiosk: &KioskSlice,
    kiosk_needs_read: bool,
) {
    if kiosk.state == KioskState::Closed {
        return;
    }
    let mut grid = Vec::new();
    if kiosk.state == KioskState::Closing {
        grid.push(stat(
            "STATUS",
            "Kiosk closing. Retaining the last read briefly.",
            Tone::Dim,
        ));
    } else if kiosk_needs_read {
        grid.push(stat(
            "STATUS",
            "Waiting for a readable kiosk view.",
            Tone::Plain,
        ));
    }
    for cell in &kiosk.cells {
        let mut row = stat("", cell.name.clone(), Tone::Bright);
        row.detail = format!(
            "Column {}, row {} · {:.0}% match",
            cell.col + 1,
            cell.row + 1,
            cell.score * 100.0
        )
        .into();
        grid.push(row);
    }
    if !grid.is_empty() {
        sections.push(section("Ducat Kiosk", grid));
    }
    if !kiosk.basket.is_empty() {
        let basket = kiosk
            .basket
            .iter()
            .map(|item| {
                let mut row = stat(
                    "",
                    format!("{} × {}", item.quantity, item.name),
                    Tone::Bright,
                );
                row.detail = format!(
                    "Basket row {} · {:.0}% match",
                    item.index + 1,
                    item.score * 100.0
                )
                .into();
                row
            })
            .collect();
        sections.push(section("Kiosk basket", basket));
    }
}

fn rewards_scan_action(
    slices: &Slices,
    context: &ViewContext,
    game: GameStatus,
    reward_needs_read: bool,
    kiosk_needs_retry: bool,
) -> (String, RewardsAction) {
    let setup = &slices.setup;
    let target = match (
        setup.preferences.relic_overlay,
        setup.preferences.kiosk_overlay,
    ) {
        (true, true) => "a relic reward screen or the Ducat Kiosk",
        (true, false) => "a relic reward screen",
        (false, true) => "the Ducat Kiosk",
        (false, false) => "",
    };
    let (target, instruction) = if kiosk_needs_retry {
        (
            if setup.preferences.kiosk_overlay {
                "the Ducat Kiosk"
            } else {
                ""
            },
            "Return to the Ducat Kiosk to see the scan result in the in-game overlay.".to_owned(),
        )
    } else if reward_needs_read {
        (
            if setup.preferences.relic_overlay {
                "a relic reward screen"
            } else {
                ""
            },
            if slices.reward.phase == RewardPhase::Armed {
                "When the reward choices appear, scan to see the result in the in-game overlay."
                    .to_owned()
            } else {
                "Return to the reward choices to see the scan result in the in-game overlay."
                    .to_owned()
            },
        )
    } else {
        (
            target,
            format!(
                "Open {target} in Warframe. Manual scan results appear in the in-game overlay."
            ),
        )
    };
    if target.is_empty() {
        (
            "Enable the relic reward or Ducat Kiosk overlay to scan that screen.".into(),
            RewardsAction::OpenSettings,
        )
    } else if matches!(context.models, ModelCheck::Unavailable(_)) {
        (
            "OCR models are unavailable. Open Diagnostics for setup and repair information.".into(),
            RewardsAction::OpenDiagnostics,
        )
    } else if slices.health.capture.state == HealthState::Failed {
        (
            "Screen capture failed. Open Diagnostics for the cause and next step.".into(),
            RewardsAction::OpenDiagnostics,
        )
    } else if game == GameStatus::Unknown {
        (
            "Voidview has yet to confirm whether Warframe is running. You can browse relic drops now."
                .into(),
            RewardsAction::BrowseRelics,
        )
    } else if game == GameStatus::NotRunning {
        (
            format!("Start Warframe to read {target}. Browse possible drops while you wait."),
            RewardsAction::BrowseRelics,
        )
    } else {
        (instruction, RewardsAction::Scan)
    }
}

fn rewards_reader_details(slices: &Slices, context: &ViewContext) -> SectionData {
    let h = &slices.health;
    section(
        "Reader details",
        vec![
            if matches!(context.models, ModelCheck::Unavailable(_)) {
                stat("OCR MODELS", "unavailable · see Diagnostics", Tone::Oxblood)
            } else {
                model_stat(&context.models)
            },
            capture_stat(slices, context.now),
            reader_status("LOG MONITOR", &h.log_monitor, context.now),
            reader_status("REWARD READER", &h.rewards, context.now),
            reader_status("KIOSK READER", &h.kiosk, context.now),
        ],
    )
}

fn reader_status(label: &str, health: &BackendHealth, now: u64) -> Stat {
    if health.message.contains("cargo xtask") || health.message.contains("VOIDVIEW_MODELS_DIR") {
        stat(label, "Model unavailable · see Diagnostics", Tone::Oxblood)
    } else {
        health_stat(label, health, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::access::{AccessMode, SetupSlice};
    use slint::Model;

    #[test]
    fn reward_and_kiosk_show_published_items_and_local_card() {
        use runtime::kiosk_poller::{ChipRect, KioskBasketRow, KioskCell, KioskSlice, KioskState};
        use runtime::reward_session::{RewardCard, RewardSlice};
        use std::sync::Arc;
        let rect = ChipRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let slices = Slices {
            setup: Arc::new(SetupSlice {
                mode: AccessMode::Full,
                ..Default::default()
            }),
            health: Arc::new(runtime::HealthSlice {
                game_running: true,
                game_presence_observed: true,
                ..Default::default()
            }),
            reward: Arc::new(RewardSlice {
                phase: RewardPhase::Resolved,
                local_reward: Some("Forma Blueprint".into()),
                cards: vec![
                    RewardCard {
                        name: "Forma Blueprint".into(),
                        source: CardSource::Log,
                        confidence: 1.0,
                        is_local: true,
                    },
                    RewardCard {
                        name: "Prime Part".into(),
                        source: CardSource::Ocr,
                        confidence: 0.91,
                        is_local: false,
                    },
                ],
                ..RewardSlice::default()
            }),
            kiosk: Arc::new(KioskSlice {
                state: KioskState::Closing,
                cells: vec![KioskCell {
                    col: 1,
                    row: 2,
                    name: "Prime Part".into(),
                    score: 0.9,
                    rect,
                }],
                basket: vec![KioskBasketRow {
                    index: 0,
                    name: "Forma Blueprint".into(),
                    quantity: 3,
                    score: 0.9,
                    rect,
                }],
                ..KioskSlice::default()
            }),
            ..Slices::default()
        };
        let data = page_rewards(&slices, &ViewContext::default());
        let rewards = data.sections.row_data(0).unwrap();
        assert_eq!(rewards.title, "Reward choices");
        assert_eq!(rewards.rows.row_count(), 2);
        let own = rewards.rows.row_data(0).unwrap();
        assert_eq!(own.label, "Choice 1 · Yours");
        assert_eq!(own.value, "Forma Blueprint");
        assert_eq!(own.detail, "Named in the game log");
        assert_eq!(
            rewards.rows.row_data(1).unwrap().detail,
            "Screen read · 91% match"
        );
        let grid = data.sections.row_data(1).unwrap();
        assert_eq!(grid.title, "Ducat Kiosk");
        assert!(grid.rows.row_data(0).unwrap().value.contains("Retaining"));
        let cell = grid.rows.row_data(1).unwrap();
        assert_eq!(cell.value, "Prime Part");
        assert_eq!(cell.detail, "Column 2, row 3 · 90% match");
        let basket = data.sections.row_data(2).unwrap();
        assert_eq!(basket.title, "Kiosk basket");
        assert_eq!(
            basket.rows.row_data(0).unwrap().value,
            "3 × Forma Blueprint"
        );
        assert_eq!(data.sections.row_data(3).unwrap().title, "Reader details");
        assert_eq!(data.rewards_action, RewardsAction::None);

        let companion = Slices {
            setup: Arc::new(SetupSlice::default()),
            ..slices
        };
        let data = page_rewards(&companion, &ViewContext::default());
        assert_eq!(data.figures.row_data(0).unwrap().value, "UNKNOWN");
        assert!(data.badge.is_empty());
        assert_eq!(data.rewards_action, RewardsAction::BrowseRelics);
        assert_eq!(data.sections.row_count(), 0);
    }

    #[test]
    fn idle_rewards_distinguishes_unobserved_absent_disabled_and_ready() {
        use std::sync::Arc;

        let mut slices = Slices {
            setup: Arc::new(SetupSlice {
                mode: AccessMode::Overlay,
                ..Default::default()
            }),
            ..Slices::default()
        };
        let mut context = ViewContext::default();
        let data = page_rewards(&slices, &context);
        assert_eq!(data.figures.row_data(0).unwrap().value, "UNKNOWN");
        assert_eq!(data.rewards_action, RewardsAction::BrowseRelics);

        Arc::make_mut(&mut slices.health).game_presence_observed = true;
        let data = page_rewards(&slices, &context);
        assert_eq!(data.figures.row_data(0).unwrap().value, "NOT RUNNING");
        assert_eq!(data.rewards_action, RewardsAction::BrowseRelics);

        context.models = ModelCheck::Unavailable("missing: cargo xtask fetch-models".into());
        let missing = page_rewards(&slices, &context);
        assert!(missing.note.contains("OCR models are unavailable"));
        assert_eq!(missing.rewards_action, RewardsAction::OpenDiagnostics);
        assert_eq!(missing.secondary_action, "Browse relics");
        let details = missing.sections.row_data(0).unwrap();
        assert_eq!(details.title, "Reader details");
        assert!(details.rows.iter().all(|row| !row.value.contains("cargo")));
        Arc::make_mut(&mut slices.health).capture =
            runtime::BackendHealth::new(HealthState::Failed, "capture was denied");
        context.models = ModelCheck::Ready;
        let failed = page_rewards(&slices, &context);
        assert!(failed.note.contains("Screen capture failed"));
        assert_eq!(failed.rewards_action, RewardsAction::OpenDiagnostics);
        assert!(
            failed
                .sections
                .row_data(0)
                .unwrap()
                .rows
                .iter()
                .any(|row| row.value.contains("capture was denied"))
        );
        Arc::make_mut(&mut slices.health).capture = runtime::BackendHealth::default();
        Arc::make_mut(&mut slices.health).game_running = true;
        assert_eq!(
            page_rewards(&slices, &context).rewards_action,
            RewardsAction::Scan
        );
        context.models = ModelCheck::Unavailable("fixture".into());
        assert_eq!(
            page_rewards(&slices, &context).rewards_action,
            RewardsAction::OpenDiagnostics
        );

        let prefs = &mut Arc::make_mut(&mut slices.setup).preferences;
        prefs.relic_overlay = false;
        prefs.kiosk_overlay = false;
        assert_eq!(
            page_rewards(&slices, &context).rewards_action,
            RewardsAction::OpenSettings
        );
    }
}
