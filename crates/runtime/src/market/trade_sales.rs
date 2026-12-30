//! Confirmed trade cues and conservative matching to current sell orders.
use super::{OrderRow, OrderSide};

#[derive(Clone, Default)]
pub struct TradeSales {
    pub events: Vec<TradeSale>,
}

#[derive(Clone)]
pub struct TradeSale {
    pub sequence: u64,
    /// Unix seconds at which the confirmed trade occurred.
    pub at: u64,
    /// IDs from an orders read strictly before the trade, or None when no such snapshot exists.
    pub known_order_ids: Option<std::sync::Arc<[String]>>,
    pub profile_generation: u64,
    pub account_generation: u64,
    pub offered: Vec<(String, u32)>,
    pub platinum: u64,
}

impl std::fmt::Debug for TradeSale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TradeSale(<redacted>)")
    }
}
impl std::fmt::Debug for TradeSales {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TradeSales")
            .field("events", &self.events.len())
            .finish()
    }
}

/// Parse an EE.log item name with a recognized private-use rank marker.
/// Unknown or mixed marker sequences are left untouched.
pub fn marked_trade_rank(name: &str) -> Option<(&str, usize)> {
    let name = name.trim();
    let i = name.find(['\u{e0aa}', '\u{e0a8}', '\u{e09f}'])?;
    let base = name[..i].trim_end();
    if base.is_empty() || base.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)) {
        return None;
    }
    let suffix = &name[i..];
    let rank = if suffix == "\u{e09f}\u{e09f}\u{e09f}\u{e09f}\u{e09f}" {
        5
    } else if suffix.chars().all(|c| matches!(c, '\u{e0aa}' | '\u{e0a8}')) {
        suffix.chars().filter(|c| *c == '\u{e0aa}').count()
    } else {
        return None;
    };
    Some((base, rank))
}

fn item_parts(name: &str) -> (&str, Option<u32>) {
    let name = name.trim();
    if let Some((base, rank)) = marked_trade_rank(name) {
        return (base, u32::try_from(rank).ok());
    }
    let parsed = name
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .and_then(|(base, suffix)| {
            suffix
                .strip_prefix("Rank ")
                .or_else(|| suffix.strip_prefix("Max Rank "))
                .or_else(|| suffix.strip_prefix("COMMON RANK "))
                .or_else(|| suffix.strip_prefix("UNCOMMON RANK "))
                .or_else(|| suffix.strip_prefix("RARE RANK "))
                .or_else(|| suffix.strip_prefix("LEGENDARY RANK "))
                .and_then(|n| n.parse().ok())
                .map(|rank| (base, Some(rank)))
        });
    parsed.unwrap_or((name, None))
}

/// Whether the game log names a fish with a size marker.
pub fn sized_fish(name: &str) -> bool {
    [" (S)", " (M)", " (L)"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

/// Recognizable extras commonly included with a trade.
pub fn likely_trade_gift(name: &str) -> bool {
    if sized_fish(name) {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "heart nyth"
            | "star amarast"
            | "tear azurite"
            | "marquise thyst"
            | "radian sentirum"
            | "esher devar"
    ) {
        return true;
    }
    let (base, rank) = item_parts(name);
    matches!(rank, None | Some(0))
        && [
            "serration",
            "vitality",
            "redirection",
            "pressure point",
            "ammo drum",
            "fast hands",
            "warm coat",
        ]
        .iter()
        .any(|item| base.eq_ignore_ascii_case(item))
}

fn matches_item(name: &str, row: &OrderRow) -> bool {
    let (base, rank) = item_parts(name);
    if rank != row.rank {
        return false;
    }
    let Some(listing) = row.name.as_deref() else {
        return false;
    };
    match row.subtype.as_deref() {
        None => base.eq_ignore_ascii_case(listing),
        Some(subtype) => {
            if subtype.eq_ignore_ascii_case("blueprint") {
                return listing.to_ascii_lowercase().ends_with(" blueprint")
                    && base.eq_ignore_ascii_case(listing);
            }
            let short = match subtype.to_ascii_lowercase().as_str() {
                "small" | "basic" => "S",
                "medium" | "adorned" => "M",
                "large" | "magnificent" => "L",
                _ => return false,
            };
            base.strip_suffix(')')
                .and_then(|s| s.rsplit_once(" ("))
                .is_some_and(|(item, size)| {
                    item.eq_ignore_ascii_case(listing) && size.eq_ignore_ascii_case(short)
                })
        }
    }
}

/// Whether the offered items could include a sale from these original listing terms.
pub fn sale_includes_order(offered: &[(String, u32)], row: &OrderRow) -> bool {
    if row.side != OrderSide::Sell
        || row.per_trade == 0
        || !row.quantity.is_multiple_of(row.per_trade)
        || row.charges.is_some()
        || row.amber_stars.is_some()
        || row.cyan_stars.is_some()
    {
        return false;
    }
    offered
        .iter()
        .filter(|(name, _)| matches_item(name, row))
        .try_fold(0u32, |sum, (_, n)| sum.checked_add(*n))
        .is_some_and(|n| n > 0 && n <= row.quantity && n.is_multiple_of(row.per_trade))
}

/// Cash proceeds may include recognizable gifts, but substantive goods make the trade a barter.
pub(crate) fn cash_received(items: &[(String, u32)]) -> bool {
    !items.iter().any(|(name, count)| {
        *count > 0 && !name.eq_ignore_ascii_case("platinum") && !likely_trade_gift(name)
    })
}

/// Returns a unique compatible listing and the exact number of units sold.
/// Extra items are ignored. When an offer or listings are ambiguous, the paid total must identify
/// exactly one listing; a unique single-item offer may have been sold at a negotiated price.
pub fn match_sale<'a>(
    offered: &[(String, u32)],
    platinum: u64,
    orders: &'a [OrderRow],
) -> Option<(&'a OrderRow, u32)> {
    if platinum == 0 {
        return None;
    }
    let has_substantive = offered
        .iter()
        .any(|(name, n)| *n > 0 && !likely_trade_gift(name));
    let has_non_fish = offered.iter().any(|(name, n)| *n > 0 && !sized_fish(name));
    let (selected, discarded): (Vec<_>, Vec<_>) =
        offered
            .iter()
            .filter(|(_, n)| *n > 0)
            .partition(|(name, _)| {
                if has_substantive {
                    !likely_trade_gift(name)
                } else if has_non_fish {
                    !sized_fish(name)
                } else {
                    true
                }
            });
    let valid = |row: &&OrderRow| {
        row.side == OrderSide::Sell
            && row.per_trade > 0
            && row.quantity.is_multiple_of(row.per_trade)
            && row.charges.is_none()
            && row.amber_stars.is_none()
            && row.cyan_stars.is_none()
    };
    // A discarded gift at the paid price could itself be the sale. Never guess.
    let mut gift_compatible = false;
    let gift_competes = orders.iter().filter(valid).any(|row| {
        let quantity = discarded
            .iter()
            .filter(|(name, _)| matches_item(name, row))
            .try_fold(0u32, |sum, (_, n)| sum.checked_add(*n));
        quantity.is_some_and(|n| {
            if n == 0 || n > row.quantity || !n.is_multiple_of(row.per_trade) {
                return false;
            }
            gift_compatible = true;
            u64::from(row.platinum) * u64::from(n / row.per_trade) == platinum
        })
    });
    if gift_competes {
        return None;
    }
    let mut candidates = Vec::new();
    for row in orders.iter().filter(valid) {
        let quantity = selected
            .iter()
            .filter(|(name, _)| matches_item(name, row))
            .try_fold(0u32, |sum, (_, n)| sum.checked_add(*n))?;
        if quantity == 0 || quantity > row.quantity || quantity % row.per_trade != 0 {
            continue;
        }
        candidates.push((row, quantity));
    }
    let multiple_items = selected.iter().any(|(name, _)| {
        selected
            .iter()
            .any(|(other, _)| !name.eq_ignore_ascii_case(other))
    });
    if candidates.len() == 1 && !multiple_items && !gift_compatible {
        return candidates.pop();
    }
    let mut priced = candidates.into_iter().filter(|(row, quantity)| {
        u64::from(row.platinum) * u64::from(quantity / row.per_trade) == platinum
    });
    let result = priced.next()?;
    priced.next().is_none().then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, price: u32) -> OrderRow {
        OrderRow {
            name: Some(name.into()),
            platinum: price,
            quantity: 20,
            per_trade: 1,
            ..Default::default()
        }
    }
    fn offered(items: &[(&str, u32)]) -> Vec<(String, u32)> {
        items.iter().map(|(name, n)| ((*name).into(), *n)).collect()
    }

    #[test]
    fn real_rank_five_and_blueprint_variants_are_matched_conservatively() {
        let marked = "Secondary Deadhead \u{e09f}\u{e09f}\u{e09f}\u{e09f}\u{e09f}";
        assert_eq!(marked_trade_rank(marked), Some(("Secondary Deadhead", 5)));
        assert!(marked_trade_rank("Secondary Deadhead \u{e09f}\u{e09f}").is_none());
        assert!(marked_trade_rank("Secondary Deadhead \u{e09f}\u{e0aa}").is_none());
        assert!(marked_trade_rank("Secondary Deadhead \u{e099}\u{e0aa}").is_none());
        let mut rank = row("Secondary Deadhead", 8);
        rank.rank = Some(5);
        assert!(match_sale(&offered(&[(marked, 1)]), 8, &[rank.clone()]).is_some());
        assert!(
            match_sale(
                &offered(&[("Secondary Deadhead \u{e09f}\u{e09f}", 1)]),
                8,
                &[rank.clone()]
            )
            .is_none()
        );
        rank.rank = Some(0);
        assert!(!sale_includes_order(&offered(&[(marked, 1)]), &rank));
        let mut blueprint = row("Cinta Upper Limb Blueprint", 14);
        blueprint.subtype = Some("blueprint".into());
        let mut crafted = blueprint.clone();
        crafted.subtype = Some("crafted".into());
        let orders = [blueprint.clone(), crafted.clone()];
        let (matched, _) =
            match_sale(&offered(&[("Cinta Upper Limb Blueprint", 1)]), 14, &orders).unwrap();
        assert_eq!(matched.subtype.as_deref(), Some("blueprint"));
        assert!(!sale_includes_order(
            &offered(&[("Cinta Upper Limb", 1)]),
            &blueprint
        ));
        assert!(!sale_includes_order(
            &offered(&[("Cinta Upper Limb Blueprint", 1)]),
            &crafted
        ));
        blueprint.name = Some("Cinta Upper Limb".into());
        assert!(!sale_includes_order(
            &offered(&[("Cinta Upper Limb", 1)]),
            &blueprint
        ));
    }

    #[test]
    fn cash_topups_exclude_substantive_received_goods() {
        assert!(cash_received(&[
            ("Platinum".into(), 12),
            ("Goopolla (S)".into(), 1)
        ]));
        assert!(!cash_received(&[
            ("Platinum".into(), 12),
            ("Fixture Prime Barrel".into(), 1)
        ]));
    }

    #[test]
    fn manual_compatibility_uses_original_terms_without_guessing_variants() {
        let mut original = row("Fixture Part", 10);
        original.quantity = 5;
        assert!(sale_includes_order(
            &offered(&[("Fixture Part", 3), ("Other Part", 1)]),
            &original
        ));
        assert!(!sale_includes_order(
            &offered(&[("Other Part", 1)]),
            &original
        ));
        assert!(!sale_includes_order(
            &offered(&[("Fixture Part", 6)]),
            &original
        ));
    }

    #[test]
    fn matches_exact_items_amid_gifts_and_variants() {
        let string = row("Cinta String Blueprint", 45);
        let mut fish = row("Goopolla", 8);
        fish.subtype = Some("small".into());
        let gift = offered(&[
            ("Cinta String Blueprint", 1),
            ("Goopolla (S)", 1),
            ("Ore", 10),
            ("Extra Mod", 1),
        ]);
        let rows = [string.clone()];
        let found = match_sale(&gift, 45, &rows).unwrap();
        assert_eq!(
            (found.0.name.as_deref(), found.1),
            (Some("Cinta String Blueprint"), 1)
        );
        assert!(match_sale(&gift, 8, &[fish.clone()]).is_none());
        assert!(match_sale(&offered(&[("Goopolla (M)", 1)]), 8, &[fish]).is_none());
        assert!(match_sale(&offered(&[("Cinta String", 1)]), 45, &[string]).is_none());
        assert!(
            match_sale(
                &offered(&[("Braton Prime Barrel", 1)]),
                10,
                &[row("Braton Prime Receiver", 10)]
            )
            .is_none()
        );
    }

    #[test]
    fn ranks_lots_and_prices_are_not_guessed() {
        let mut mod_row = row("Invented Mod", 40);
        mod_row.rank = Some(10);
        assert!(
            match_sale(
                &offered(&[("Invented Mod (Max Rank 10)", 1)]),
                40,
                &[mod_row.clone()]
            )
            .is_some()
        );
        assert!(
            match_sale(
                &offered(&[("Invented Mod (Rank 9)", 1)]),
                40,
                &[mod_row.clone()]
            )
            .is_none()
        );
        assert!(match_sale(&offered(&[("Invented Mod", 1)]), 40, &[mod_row]).is_none());
        let mut arcane = row("Arcane Grace", 40);
        arcane.rank = Some(3);
        assert!(
            match_sale(
                &offered(&[("Arcane Grace \u{e0aa}\u{e0aa}\u{e0aa}\u{e0a8}\u{e0a8}", 1)]),
                40,
                &[arcane.clone()]
            )
            .is_some()
        );
        assert!(
            match_sale(
                &offered(&[("Arcane Grace \u{e0aa}\u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}", 1)]),
                40,
                &[arcane]
            )
            .is_none()
        );
        let mut lot = row("Ore", 20);
        lot.per_trade = 5;
        let mut second = lot.clone();
        second.platinum = 25;
        second.order_id = "other".into();
        let rows = [lot, second];
        assert!(match_sale(&offered(&[("Ore", 3)]), 20, &rows).is_none());
        assert_eq!(
            match_sale(&offered(&[("Ore", 5), ("Ore", 5)]), 50, &rows)
                .unwrap()
                .0
                .order_id,
            "other"
        );
        assert!(match_sale(&offered(&[("Ore", 5)]), 30, &rows).is_none());
    }
    #[test]
    fn rarity_markers_fish_quality_and_ambiguous_gifts() {
        let mut mod_row = row("Cunning Drift", 15);
        mod_row.rank = Some(0);
        for rarity in ["COMMON", "UNCOMMON", "RARE", "LEGENDARY"] {
            let name = format!("Cunning Drift ({rarity} RANK 0)");
            assert!(match_sale(&[(name, 1)], 15, &[mod_row.clone()]).is_some());
        }
        assert!(
            match_sale(
                &offered(&[("Cunning Drift (RARE RANK 1)", 1)]),
                15,
                &[mod_row]
            )
            .is_none()
        );
        let mut fish = row("Goopolla", 8);
        fish.subtype = Some("basic".into());
        assert!(match_sale(&offered(&[("Goopolla (S)", 1)]), 8, &[fish.clone()]).is_some());
        let gift = offered(&[("Cinta String Blueprint", 1), ("Goopolla (S)", 1)]);
        assert!(match_sale(&gift, 45, &[fish.clone()]).is_none());
        let rows = [row("Cinta String Blueprint", 45), fish.clone()];
        assert_eq!(
            match_sale(&gift, 45, &rows).unwrap().0.name.as_deref(),
            Some("Cinta String Blueprint")
        );
        let tied = [row("Cinta String Blueprint", 45), {
            fish.platinum = 45;
            fish
        }];
        assert!(match_sale(&gift, 45, &tied).is_none());
        assert!(match_sale(&offered(&[("Cinta String Blueprint", 1)]), 40, &rows).is_some());
    }

    #[test]
    fn refuses_unverifiable_variants_and_malformed_lots() {
        for variant in 0..3 {
            let mut item = row("Sculpture", 10);
            match variant {
                0 => item.charges = Some(0),
                1 => item.amber_stars = Some(0),
                _ => item.cyan_stars = Some(0),
            }
            assert!(match_sale(&offered(&[("Sculpture", 1)]), 10, &[item]).is_none());
        }
        let mut lot = row("Ore", 20);
        lot.per_trade = 3;
        lot.quantity = 10;
        assert!(match_sale(&offered(&[("Ore", 3)]), 20, &[lot.clone()]).is_none());
        lot.quantity = 9;
        lot.per_trade = 0;
        assert!(match_sale(&offered(&[("Ore", 3)]), 20, &[lot]).is_none());
    }
    #[test]
    fn main_item_beats_matching_gift_and_supports_negotiated_price() {
        let items = offered(&[("Cinta String Blueprint", 1), ("Goopolla (S)", 1)]);
        let main = row("Cinta String Blueprint", 50);
        let mut fish = row("Goopolla", 45);
        fish.subtype = Some("small".into());
        let rows = [main.clone(), fish.clone()];
        assert!(match_sale(&items, 45, &rows).is_none());
        let mut cheaper_fish = fish.clone();
        cheaper_fish.platinum = 20;
        let alternate = [main.clone(), cheaper_fish];
        assert!(match_sale(&items, 45, &alternate).is_none());
        assert!(match_sale(&items, 50, &alternate).is_some());
        assert_eq!(
            match_sale(&items, 45, std::slice::from_ref(&main))
                .unwrap()
                .0
                .name
                .as_deref(),
            Some("Cinta String Blueprint")
        );
        assert!(match_sale(&items, 45, &[fish]).is_none());
        assert!(match_sale(&items, 50, &[main]).is_some());
        assert!(likely_trade_gift("Vitality (RARE RANK 0)"));
        assert!(!likely_trade_gift("Vitality (BOGUS RANK 0)"));
        assert!(!likely_trade_gift("Vitality (RARE RANK 1)"));
        let mut mod_row = row("Vitality", 10);
        mod_row.rank = Some(0);
        let mut fish = row("Goopolla", 10);
        fish.subtype = Some("small".into());
        let rows = [mod_row, fish];
        let items = offered(&[("Vitality (RARE RANK 0)", 1), ("Goopolla (S)", 1)]);
        assert!(match_sale(&items, 10, &rows).is_none());
    }
}
