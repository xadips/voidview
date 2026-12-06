//! The reward slice's lines for `watch`.

use runtime::RewardSlice;
use runtime::reward_session::{CardSource, PoolBasis, RewardPhase};

fn source_name(source: CardSource) -> &'static str {
    match source {
        CardSource::Log => "log",
        CardSource::Ocr => "ocr",
    }
}

fn pool_name(pool: PoolBasis) -> &'static str {
    match pool {
        PoolBasis::None => "none",
        PoolBasis::Squad => "squad",
        PoolBasis::Everything => "everything",
    }
}

fn card_lines(slice: &RewardSlice) -> Vec<String> {
    let mut lines = Vec::new();
    if slice.cards.is_empty() {
        return lines;
    }
    let interface = slice.interface.as_deref().unwrap_or("?");
    lines.push(format!(
        "reward: {} cards ({interface} interface, {} pool)",
        slice.cards.len(),
        pool_name(slice.pool),
    ));
    for (i, card) in slice.cards.iter().enumerate() {
        lines.push(format!(
            "  {}. {}  [{} {:.0}%]{}",
            i + 1,
            card.name,
            source_name(card.source),
            card.confidence * 100.0,
            if card.is_local { "  (you)" } else { "" },
        ));
    }
    if let Some(t) = slice.timings {
        lines.push(format!(
            "  timings: log event to capture {} ms, capture {} ms, OCR {} ms ({} read{})",
            t.trigger_to_capture_ms,
            t.capture_ms,
            t.ocr_ms,
            t.attempts,
            if t.attempts == 1 { "" } else { "s" },
        ));
    }
    lines
}

/// What `watch` prints when the reward slice changed.
pub fn lines(slice: &RewardSlice) -> Vec<String> {
    match slice.phase {
        RewardPhase::Idle => vec!["reward: idle".to_owned()],
        RewardPhase::Armed => vec![format!(
            "reward: squad loaded ({} pool)",
            pool_name(slice.pool)
        )],
        RewardPhase::Reading => vec![format!(
            "reward: screen {} up, reading{}",
            slice.session.unwrap_or(0),
            slice
                .expected_cards
                .map_or_else(String::new, |n| format!(" ({n} cards)")),
        )],
        RewardPhase::Unread => vec![format!(
            "reward: screen {} could not be read",
            slice.session.unwrap_or(0)
        )],
        RewardPhase::Resolved => card_lines(slice),
    }
}

#[cfg(test)]
mod tests {
    use runtime::reward_session::{RewardCard, Timings};

    use super::*;

    fn resolved() -> RewardSlice {
        RewardSlice {
            session: Some(3),
            phase: RewardPhase::Resolved,
            expected_cards: Some(2),
            pool: PoolBasis::Squad,
            cards: vec![
                RewardCard {
                    name: "Braton Prime Blueprint".into(),
                    source: CardSource::Log,
                    confidence: 1.0,
                    is_local: true,
                },
                RewardCard {
                    name: "2X Forma Blueprint".into(),
                    source: CardSource::Ocr,
                    confidence: 0.94,
                    is_local: false,
                },
            ],
            interface: Some("full".into()),
            timings: Some(Timings {
                trigger_to_capture_ms: 12,
                capture_ms: 30,
                ocr_ms: 41,
                attempts: 2,
                log_stale_ms: 7_500,
            }),
            ..RewardSlice::default()
        }
    }

    #[test]
    fn a_read_screen_prints_its_cards_in_order_with_source_and_timings() {
        assert_eq!(
            lines(&resolved()),
            [
                "reward: 2 cards (full interface, squad pool)",
                "  1. Braton Prime Blueprint  [log 100%]  (you)",
                "  2. 2X Forma Blueprint  [ocr 94%]",
                "  timings: log event to capture 12 ms, capture 30 ms, OCR 41 ms (2 reads)",
            ]
        );
    }

    #[test]
    fn every_other_phase_prints_one_line() {
        let phase = |phase| {
            lines(&RewardSlice {
                phase,
                session: Some(2),
                ..RewardSlice::default()
            })
        };
        assert_eq!(phase(RewardPhase::Idle), ["reward: idle"]);
        assert_eq!(
            phase(RewardPhase::Reading),
            ["reward: screen 2 up, reading"]
        );
        assert_eq!(
            phase(RewardPhase::Unread),
            ["reward: screen 2 could not be read"]
        );
        assert_eq!(phase(RewardPhase::Armed).len(), 1);
    }
}
