use runtime::data::{Trade, TradeKind};
use std::collections::BTreeMap;

pub(super) fn ranked_offer(trade: &Trade) -> Option<(String, u32)> {
    if trade.kind == TradeKind::Exchange
        || trade.item.contains('→')
        || !trade.source.eq_ignore_ascii_case("EE.log")
    {
        return None;
    }
    let parts: Vec<_> = trade.item.split(", ").collect();
    let mut name = None;
    let mut ranks = BTreeMap::<usize, u32>::new();
    for part in &parts {
        let (base, rank) = super::art::marked_rank(part)?;
        if base.is_empty() || name.is_some_and(|existing| existing != base) {
            return None;
        }
        name = Some(base);
        let count = if parts.len() == 1 { trade.quantity } else { 1 };
        *ranks.entry(rank).or_default() += count;
    }
    let name = name?;
    let count = ranks.values().sum();
    let breakdown = ranks
        .iter()
        .rev()
        .map(|(rank, count)| {
            if ranks.len() == 1 {
                format!("Rank {rank}")
            } else {
                format!("Rank {rank} ×{count}")
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    Some((format!("{name} · {breakdown}"), count))
}
pub(super) fn display_category(t: &Trade) -> &str {
    if ranked_offer(t).is_some()
        && (t.item.starts_with("Arcane ") || t.category.eq_ignore_ascii_case("Arcane"))
    {
        return "Arcane";
    }
    if t.category.eq_ignore_ascii_case("other")
        && t.item.rsplit_once(" (").is_some_and(|(_, suffix)| {
            [
                "COMMON RANK ",
                "UNCOMMON RANK ",
                "RARE RANK ",
                "LEGENDARY RANK ",
            ]
            .iter()
            .any(|prefix| {
                suffix
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(')'))
                    .is_some_and(|rank| {
                        !rank.is_empty() && rank.chars().all(|c| c.is_ascii_digit())
                    })
            })
        })
    {
        "Mod"
    } else {
        &t.category
    }
}
