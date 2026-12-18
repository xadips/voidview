//! Normalize a confirmed offer as one cash flow.
use crate::data::{Trade, TradeKind};
use runtime_api::CompletedTrade;

pub(super) fn normalize(event: CompletedTrade) -> Option<(String, Trade)> {
    fn side(items: &[(String, u32)]) -> (u64, Vec<(String, u32)>) {
        let mut platinum = 0u64;
        let mut other = Vec::new();
        for (name, quantity) in items {
            if name.eq_ignore_ascii_case("PLATINUM") {
                platinum = platinum.saturating_add(u64::from(*quantity));
            } else {
                other.push((name.clone(), *quantity));
            }
        }
        (platinum, other)
    }
    fn label(items: &[(String, u32)]) -> String {
        items
            .iter()
            .map(|(name, n)| {
                if *n == 1 {
                    name.clone()
                } else {
                    format!("{name} x {n}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
    let (offered_plat, mut offered) = side(&event.offered);
    let (received_plat, mut received) = side(&event.received);
    let (kind, platinum) = match received_plat.cmp(&offered_plat) {
        std::cmp::Ordering::Greater => (TradeKind::Sale, received_plat - offered_plat),
        std::cmp::Ordering::Less => (TradeKind::Purchase, offered_plat - received_plat),
        std::cmp::Ordering::Equal => (TradeKind::Exchange, 0),
    };
    let one_sided = match (kind, offered.is_empty(), received.is_empty()) {
        (TradeKind::Sale, false, true) => Some(&mut offered),
        (TradeKind::Purchase, true, false) => Some(&mut received),
        _ => None,
    };
    if let Some(items) = one_sided
        && items.len() > 1
        && items.iter().all(|(name, _)| name == &items[0].0)
    {
        let quantity = items
            .iter()
            .try_fold(0u32, |total, (_, count)| total.checked_add(*count))?;
        items[0].1 = quantity;
        items.truncate(1);
    }
    let (item, quantity) = if received.is_empty() && offered.len() == 1 {
        (offered[0].0.clone(), offered[0].1)
    } else if offered.is_empty() && received.len() == 1 {
        (received[0].0.clone(), received[0].1)
    } else if received.is_empty() && !offered.is_empty() {
        (label(&offered), 1)
    } else if offered.is_empty() && !received.is_empty() {
        (label(&received), 1)
    } else {
        (
            format!("{} → {}", label(&event.offered), label(&event.received)),
            1,
        )
    };
    let category = if offered.len() + received.len() > 1 {
        "Bundle"
    } else {
        let lower = item.to_ascii_lowercase();
        if lower.contains(" relic") {
            "Relic"
        } else if lower.contains(" arcane") || lower.starts_with("arcane ") {
            "Arcane"
        } else if lower.ends_with(" set") {
            "Set"
        } else if lower.contains(" prime") {
            "Prime"
        } else {
            "Other"
        }
    };
    if item.len() > 256 {
        return None;
    }
    let key = format!(
        "trade:{}:{}",
        event.at.saturating_sub(event.uptime_ms / 1000),
        event.uptime_ms
    );
    Some((
        key,
        Trade {
            at: event.at,
            kind,
            item,
            quantity,
            platinum,
            partner: Some(event.partner),
            source: "EE.log".into(),
            category: category.into(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(offered: Vec<(&str, u32)>, received: Vec<(&str, u32)>) -> CompletedTrade {
        CompletedTrade {
            at: 1_700_000_100,
            uptime_ms: 100_000,
            partner: "Example".into(),
            offered: offered.into_iter().map(|(n, q)| (n.into(), q)).collect(),
            received: received.into_iter().map(|(n, q)| (n.into(), q)).collect(),
        }
    }
    #[test]
    fn repeated_items_collapse_only_for_one_sided_cash_trades() {
        let rank = "Arcane Steadfast \u{e0aa}\u{e0aa}";
        let (_, sale) =
            normalize(event(vec![(rank, 2), (rank, 3)], vec![("PLATINUM", 50)])).unwrap();
        assert_eq!(
            (
                sale.item.as_str(),
                sale.quantity,
                sale.category.as_str(),
                sale.platinum
            ),
            (rank, 5, "Arcane", 50)
        );
        let (_, purchase) = normalize(event(vec![("PLATINUM", 30)], vec![(rank, 1); 8])).unwrap();
        assert_eq!(
            (purchase.item.as_str(), purchase.quantity, purchase.platinum),
            (rank, 8, 30)
        );
        let long_rank = "Arcane Exceptionally Long Synthetic Name For Regression \u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}";
        assert!((long_rank.len() + 2) * 6 > 256);
        let (_, long_purchase) =
            normalize(event(vec![("PLATINUM", 60)], vec![(long_rank, 1); 6])).unwrap();
        assert_eq!(
            (long_purchase.item.as_str(), long_purchase.quantity),
            (long_rank, 6)
        );
        let (_, mixed) = normalize(event(
            vec![("PLATINUM", 30)],
            vec![(rank, 1), ("Arcane Steadfast \u{e0aa}", 1)],
        ))
        .unwrap();
        assert_eq!((mixed.quantity, mixed.category.as_str()), (1, "Bundle"));
        let (_, barter) = normalize(event(vec![(rank, 1), (rank, 1)], vec![("Other", 1)])).unwrap();
        assert_eq!((barter.kind, barter.quantity), (TradeKind::Exchange, 1));
        assert!(
            normalize(event(
                vec![("PLATINUM", 1)],
                vec![(rank, u32::MAX), (rank, 1)]
            ))
            .is_none()
        );
    }
    #[test]
    fn cash_flows_and_barter_preserve_both_sides() {
        let (_, sale) =
            normalize(event(vec![("Invented Prime", 3)], vec![("PLATINUM", 100)])).unwrap();
        assert_eq!(
            (
                sale.kind,
                sale.platinum,
                sale.item.as_str(),
                sale.quantity,
                sale.category.as_str()
            ),
            (TradeKind::Sale, 100, "Invented Prime", 3, "Prime")
        );
        let (_, mixed) = normalize(event(
            vec![("Invented A", 1), ("PLATINUM", 20)],
            vec![("Invented B", 1), ("PLATINUM", 50)],
        ))
        .unwrap();
        assert_eq!((mixed.kind, mixed.platinum), (TradeKind::Sale, 30));
        assert!(mixed.item.contains("Invented A") && mixed.item.contains("Invented B"));
        let (_, barter) =
            normalize(event(vec![("Invented A", 1)], vec![("Invented B", 1)])).unwrap();
        assert_eq!((barter.kind, barter.platinum), (TradeKind::Exchange, 0));
    }
}
