//! Text for what the runtime publishes. Pure functions over slices, so they are tested without a
//! runtime. Nothing here prints an account id, an order id, a token or an email.

use crate::{kiosk_poller, reward_session};
use runtime::access::SetupSlice;
use runtime::collection::CollectionSlice;
use runtime::market::{LinkState, MarketSlice, OrderSide, OrderStatus};
use runtime::{
    BackendHealth, HealthSlice, HealthState, IntentError, MemoryFix, Outcome, SecretBacking, Slices,
};

pub const fn state_name(state: HealthState) -> &'static str {
    match state {
        HealthState::Ready => "ready",
        HealthState::Idle => "idle",
        HealthState::Degraded => "degraded",
        HealthState::Failed => "failed",
        HealthState::Off => "off",
    }
}

/// CLI display order of the shared backend rows.
pub fn health_rows(health: &HealthSlice) -> [(&'static str, &BackendHealth); 13] {
    let mut rows = health.rows().map(|(key, _, row)| (key, row));
    if let Some(index) = rows.iter().position(|(key, _)| *key == "memory_access")
        && index > 1
    {
        rows[1..=index].rotate_right(1);
    }
    rows
}

fn row_line(name: &str, row: &BackendHealth) -> String {
    let mut line = format!("{name}: {}", state_name(row.state));
    if !row.message.is_empty() {
        line.push_str(" - ");
        line.push_str(&row.message);
    }
    line
}

pub use runtime::presentation::age;

pub fn setup_line(setup: &SetupSlice) -> String {
    let mut line = format!(
        "setup: mode={} configured={} mastery_marks={}",
        setup.mode.as_str(),
        if setup.configured { "yes" } else { "no" },
        if setup.preferences.mastery_marks {
            "on"
        } else {
            "off"
        },
    );
    if let Some(note) = &setup.note {
        line.push_str(&format!(" ({note})"));
    }
    line
}

pub fn collection_lines(collection: &CollectionSlice, now: u64) -> Vec<String> {
    let totals = &collection.totals;
    let mut lines = vec![format!(
        "collection: {} entries, {} owned, {} missing, {} mastered of {} eligible, {} priced, worth {}p",
        collection.total_entries,
        totals.owned,
        totals.missing,
        totals.mastered,
        totals.mastery_eligible,
        totals.priced,
        totals.worth,
    )];
    lines.push(match &collection.snapshot {
        Some(meta) if meta.is_fake() => "snapshot: fake session".to_owned(),
        Some(meta) => {
            let at = u64::try_from(meta.observed_at().unix_seconds()).unwrap_or_default();
            format!("snapshot: from {}, {} ago", meta.source(), age(now, at))
        }
        None => "snapshot: none saved".to_owned(),
    });
    lines.push(format!(
        "inventory read: {:?}, ownership {}",
        collection.inventory,
        if collection.ownership_verified {
            "verified (Full access)"
        } else {
            "not verified (needs Full access)"
        },
    ));
    if let Some(progress) = &collection.pricing {
        lines.push(format!("pricing: {}/{}", progress.done, progress.total));
    }
    lines
}

pub fn market_lines(market: &MarketSlice) -> Vec<String> {
    let link = match market.link {
        LinkState::Unlinked => "unlinked",
        LinkState::Linked => "linked",
        LinkState::NeedsRelink => "needs relinking",
    };
    let backing = match market.backing {
        Some(SecretBacking::Keyring) => "OS keyring",
        Some(SecretBacking::Session) => "this session only",
        None => "nothing stored",
    };
    let mut lines = vec![format!(
        "market: {link}, token in {backing}, {} orders, {}p listed, {} flagged",
        market.orders.len(),
        market.listed_platinum,
        market.flagged,
    )];
    if let Some(note) = &market.backing_note {
        lines.push(format!("market note: {note}"));
    }
    lines
}

pub fn memory_fix_lines(fix: &MemoryFix) -> Vec<String> {
    let mut lines = vec![match fix.scope {
        Some(scope) => format!("memory fix (kernel.yama.ptrace_scope={scope}):"),
        None => "memory fix:".to_owned(),
    }];
    for option in &fix.options {
        lines.push(format!("  - {}", option.summary));
        lines.extend(
            option
                .commands
                .iter()
                .map(|command| format!("      {command}")),
        );
    }
    lines.push(format!("  note: {}", fix.trade_off));
    lines
}

pub fn status_report(version: &str, slices: &Slices, now: u64) -> String {
    let mut lines = vec![
        format!("voidview-cli {version}"),
        setup_line(&slices.setup),
        format!(
            "game: {}",
            if slices.health.game_running {
                "running"
            } else {
                "not running"
            }
        ),
        "health:".to_owned(),
    ];
    lines.extend(
        health_rows(&slices.health)
            .into_iter()
            .map(|(name, row)| format!("  {}", row_line(name, row))),
    );
    if let Some(fix) = &slices.health.memory_fix {
        lines.extend(
            memory_fix_lines(fix)
                .into_iter()
                .map(|line| format!("  {line}")),
        );
    }
    if !slices.health.acquisition_stages.is_empty() {
        lines.push("last inventory read:".to_owned());
        lines.extend(slices.health.acquisition_stages.iter().map(|stage| {
            format!(
                "  {}: {} - {}",
                stage.stage,
                state_name(stage.state),
                stage.message
            )
        }));
    }
    lines.extend(collection_lines(&slices.collection, now));
    lines.extend(market_lines(&slices.market));
    lines.join("\n") + "\n"
}

/// What the player reads for an intent that did not succeed.
pub fn failure_text(error: &IntentError) -> String {
    error.to_string()
}

pub fn outcome_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Accepted => "accepted".to_owned(),
        Outcome::Done => "done".to_owned(),
        Outcome::Failed(error) => format!("failed: {}", failure_text(error)),
    }
}

/// The sell orders and buy orders the market slice holds, without ids.
pub fn orders_lines(market: &MarketSlice) -> Vec<String> {
    if market.orders.is_empty() {
        return vec!["no orders".to_owned()];
    }
    market
        .orders
        .iter()
        .map(|order| {
            let side = match order.side {
                OrderSide::Sell => "sell",
                OrderSide::Buy => "buy ",
            };
            let status = match order.status {
                OrderStatus::Unverifiable => String::new(),
                OrderStatus::Ok => " [matches the collection]".to_owned(),
                OrderStatus::Missing => " [not in the collection]".to_owned(),
                OrderStatus::Overshoot { owned } => format!(" [lists more than the {owned} held]"),
            };
            format!(
                "{side} {}x {}: {}p per trade{}{}",
                order.quantity,
                order.name.as_deref().unwrap_or("(unknown item)"),
                order.platinum,
                if order.visible { "" } else { " (hidden)" },
                status,
            )
        })
        .collect()
}

/// What changed between two sets of slices, one line each, for `watch`.
pub fn slice_changes(before: &Slices, after: &Slices, now: u64) -> Vec<String> {
    let mut lines = Vec::new();
    if before.setup != after.setup {
        lines.push(setup_line(&after.setup));
    }
    if before.collection != after.collection {
        let collection = &after.collection;
        lines.push(format!(
            "collection: {} entries, {} matching, inventory read {:?}{}",
            collection.total_entries,
            collection.matching,
            collection.inventory,
            collection
                .pricing
                .as_ref()
                .map_or_else(String::new, |p| format!(", pricing {}/{}", p.done, p.total)),
        ));
        if before.collection.snapshot != collection.snapshot
            && let Some(first) = collection_lines(collection, now).get(1)
        {
            lines.push(first.clone());
        }
    }
    if before.mastery != after.mastery {
        lines.push(format!(
            "mastery: available={} unmastered={}",
            after.mastery.available,
            after.mastery.items.len()
        ));
    }
    if before.reward != after.reward {
        lines.extend(reward_session::lines(&after.reward));
    }
    if before.kiosk != after.kiosk {
        lines.extend(kiosk_poller::lines(&after.kiosk));
    }
    if before.worldstate != after.worldstate {
        lines.push("worldstate: changed".to_owned());
    }
    if before.rivens != after.rivens {
        lines.push(format!(
            "rivens: {} owned, {} shown",
            after.rivens.total, after.rivens.matching
        ));
    }
    if before.market != after.market {
        lines.extend(market_lines(&after.market).into_iter().take(1));
    }
    if before.selling != after.selling {
        lines.push(format!(
            "selling: {} candidates, inventory {}",
            after.selling.rows.len(),
            if after.selling.inventory_verified {
                "verified"
            } else {
                "unverified"
            }
        ));
    }
    if before.health != after.health {
        lines.extend(health_changes(&before.health, &after.health));
    }
    lines
}

fn health_changes(before: &HealthSlice, after: &HealthSlice) -> Vec<String> {
    let mut lines = Vec::new();
    if before.game_running != after.game_running {
        lines.push(format!(
            "game: {}",
            if after.game_running {
                "running"
            } else {
                "not running"
            }
        ));
    }
    for ((name, old), (_, new)) in health_rows(before).into_iter().zip(health_rows(after)) {
        if old != new {
            lines.push(format!("health {}", row_line(name, new)));
        }
    }
    if before.memory_fix != after.memory_fix {
        match &after.memory_fix {
            Some(fix) => lines.extend(memory_fix_lines(fix)),
            None => lines.push("memory fix: cleared".to_owned()),
        }
    }
    if before.acquisition_stages != after.acquisition_stages {
        for stage in &after.acquisition_stages {
            lines.push(format!(
                "stage {}: {} - {}",
                stage.stage,
                state_name(stage.state),
                stage.message
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use runtime::market::OrderRow;

    use super::*;

    fn health(state: HealthState, message: &str) -> BackendHealth {
        BackendHealth::new(state, message)
    }

    #[test]
    fn a_status_report_has_every_section_and_no_secrets() {
        let mut slices = Slices::default();
        let health = Arc::make_mut(&mut slices.health);
        health.memory_access = health_with(
            HealthState::Idle,
            "Memory access is checked when Warframe runs",
        );
        health.database = health_with(HealthState::Ready, "Local store available");

        let report = status_report("0.1.0", &slices, 1_000);

        assert!(report.starts_with("voidview-cli 0.1.0\nsetup: mode=companion"));
        assert!(report.contains("game: not running"));
        assert!(
            report.contains("  memory_access: idle - Memory access is checked when Warframe runs")
        );
        assert!(report.contains("  database: ready - Local store available"));
        assert!(report.contains("collection: 0 entries, 0 owned"));
        assert!(report.contains("snapshot: none saved"));
        assert!(report.contains("market: unlinked, token in nothing stored, 0 orders"));
        assert!(report.ends_with('\n'));
    }

    fn health_with(state: HealthState, message: &str) -> BackendHealth {
        health(state, message)
    }

    #[test]
    fn orders_print_without_ids_and_say_what_they_disagree_with() {
        let mut market = MarketSlice::default();
        assert_eq!(orders_lines(&market), ["no orders"]);

        market.orders = vec![
            OrderRow {
                order_id: "secret-order-id".into(),
                name: Some("Serration".into()),
                platinum: 12,
                quantity: 1,
                visible: true,
                status: OrderStatus::Ok,
                ..OrderRow::default()
            },
            OrderRow {
                order_id: "another-secret".into(),
                name: None,
                side: OrderSide::Buy,
                platinum: 3,
                quantity: 2,
                visible: false,
                status: OrderStatus::Overshoot { owned: 1 },
                ..OrderRow::default()
            },
        ]
        .into();

        let lines = orders_lines(&market);

        assert_eq!(
            lines[0],
            "sell 1x Serration: 12p per trade [matches the collection]"
        );
        assert_eq!(
            lines[1],
            "buy  2x (unknown item): 3p per trade (hidden) [lists more than the 1 held]"
        );
        assert!(lines.iter().all(|line| !line.contains("secret")));
    }
}
