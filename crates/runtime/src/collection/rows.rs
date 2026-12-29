//! What a row knows beyond its inventory entry, and the pure functions that fill it in.
//!
//! A row is built in three layers, each recomputed only when its own inputs change: the entry the
//! backend reported (`raw`), the same entry described by the catalogue (`enrich`: name, category,
//! artwork, ducats), and that with prices (`price`). Queries read the last layer; mastery and the
//! market read the second, which prices never touch.

use warframe_acquisition::{CatalogIndex, DucatTable, PriceTable};
use warframe_domain::Category;

use super::CollectionRow;

/// Where canonical artwork lives: WFCD's image directory, which `CatalogMetadata::image_name`
/// names files in.
pub const ARTWORK_BASE_URL: &str =
    "https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/";

/// The wire spelling of a category, which `Sort::CategoryAsc` orders by.
pub(crate) const fn category_key(category: Category) -> &'static str {
    match category {
        Category::Frame => "frame",
        Category::Weapon => "weapon",
        Category::Companion => "companion",
        Category::PrimePart => "prime_part",
        Category::Relic => "relic",
        Category::Resource => "resource",
        Category::Blueprint => "blueprint",
        Category::Vehicle => "vehicle",
        Category::Mod => "mod",
        Category::Arcane => "arcane",
    }
}

const fn earns_mastery(category: Category) -> bool {
    matches!(
        category,
        Category::Frame | Category::Weapon | Category::Companion | Category::Vehicle
    )
}

impl CollectionRow {
    /// The artwork's canonical URL, from the catalogue's image name.
    pub fn image_url(&self) -> Option<String> {
        self.image_name.as_deref().map(warframe_domain::artwork_url)
    }

    /// Count of copies whose identity can support an ownership-bound market action.
    pub(crate) fn market_quantity(&self) -> u32 {
        if self
            .catalog_path()
            .starts_with("/Lotus/Upgrades/Mods/Randomized/Raw")
        {
            self.quantity.min(self.tradable_copies.unwrap_or(0))
        } else {
            self.quantity
        }
    }

    /// What the pile is worth, or `None` when the item has no price.
    pub fn stack_value(&self) -> Option<u64> {
        self.platinum
            .map(|platinum| u64::from(platinum) * u64::from(self.quantity))
    }

    /// What the pile is worth to a seller: the same unit price over only as many copies as
    /// warframe.market completes in a month, and only if one copy clears `floor`. An absent trade
    /// count means nobody bought one, so it counts zero rather than "no limit".
    pub fn sellable_value(&self, floor: u32) -> Option<u64> {
        let platinum = self.platinum?;
        if platinum < floor {
            return Some(0);
        }
        let tradable = self.quantity.min(self.monthly_trades.unwrap_or(0));
        Some(u64::from(platinum) * u64::from(tradable))
    }

    /// Where a card sits when the collection is read as a to-do: unmastered equipment (0), mastered
    /// equipment (1), then everything that earns no mastery whatever its flag says (2).
    pub fn mastery_order(&self) -> u8 {
        match self.category {
            Some(category) if earns_mastery(category) => u8::from(self.mastered),
            _ => 2,
        }
    }

    pub(crate) fn earns_mastery(&self) -> bool {
        self.category.is_some_and(earns_mastery)
    }

    /// Whether these copies are fully ranked, or `None` when the ceiling is unknown, which is not
    /// the same answer as "no": a riven publishes a sentinel instead of a rank limit.
    pub fn at_max_rank(&self) -> Option<bool> {
        Some(self.rank.unwrap_or(0) >= self.max_rank?)
    }

    /// How the rank reads on the card; `None` for the unranked stack, which is most of the
    /// collection.
    pub fn rank_label(&self) -> Option<String> {
        let rank = self.rank?;
        Some(match self.max_rank {
            Some(max) => format!("Rank {rank}/{max}"),
            None => format!("Rank {rank}"),
        })
    }

    /// Whether some copy sits in no build. An unknown count never passes: a row stored before the
    /// app counted must not be offered as spare.
    pub fn has_unequipped_copy(&self) -> bool {
        self.equipped
            .is_some_and(|equipped| equipped < self.quantity)
    }

    /// The unranked stack of a mod or arcane, which also holds every rank-0 copy.
    pub fn is_unranked_upgrade(&self) -> bool {
        self.rank.is_none()
            && self.rank_counts.is_empty()
            && matches!(self.category, Some(Category::Mod | Category::Arcane))
    }

    /// Whether one copy is priced at `min_price` or more. Above zero an unpriced row fails.
    pub fn meets_min_price(&self, min_price: u32) -> bool {
        min_price == 0 || self.platinum.is_some_and(|platinum| platinum >= min_price)
    }

    /// Whether a live lookup for this row would be an answer the row keeps: owned, unranked (the
    /// market answers about rank 0, and a ranked row would discard it) and resolvable.
    pub(crate) fn live_lookup_name(&self) -> Option<&str> {
        let unranked = self.rank.unwrap_or(0) == 0;
        (self.quantity > 0 && unranked)
            .then_some(self.market_name.as_deref())
            .flatten()
    }
}

/// Describes `raw` by the catalogue. A row the catalogue does not list keeps what the backend
/// said; ducats describe the item rather than a sale, so a missing part carries them too.
pub(crate) fn enrich(
    raw: &[CollectionRow],
    catalog: Option<&CatalogIndex>,
    ducats: Option<&DucatTable>,
) -> Vec<CollectionRow> {
    raw.iter()
        .map(|row| {
            let mut row = row.clone();
            let path = row.catalog_path().to_owned();
            if let Some(catalog) = catalog {
                if let Some(metadata) = catalog.resolve(&path) {
                    row.name = metadata.name().to_owned();
                    row.category = metadata.category().or(row.category);
                    row.max_rank = row.max_rank.or(metadata.fusion_limit());
                } else if row.category == Some(Category::Resource)
                    && let Some(name) = catalog.public_item_name(&path)
                {
                    row.name = name.to_owned();
                }
                if let Some(image) = catalog.artwork_name(&path) {
                    row.image_name = Some(image.to_owned());
                }
            }
            if let Some(ducats) = ducats {
                row.ducats = ducats.get(&path);
            }
            row
        })
        .collect()
}

/// Prices `rows` from the table. A row the player does not hold carries no price: mastery is not
/// ownership. A ranked row is priced at its own rank, and a live answer never reaches one, because
/// warframe.market answers about rank 0.
pub(crate) fn price(rows: &[CollectionRow], table: Option<&PriceTable>) -> Vec<CollectionRow> {
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            row.platinum = None;
            row.platinum_ceiling = None;
            row.live = false;
            row.priceable = false;
            row.monthly_trades = None;
            row.market_name = None;
            let Some(table) = table.filter(|_| row.quantity > 0) else {
                return row;
            };
            let Some(market_name) = table.market_name(&row.name) else {
                return row;
            };
            let quote = table.ranked_price_for(&market_name, row.rank, row.at_max_rank());
            row.platinum = quote.platinum;
            row.platinum_ceiling = quote.ceiling;
            row.live = row.rank.unwrap_or(0) == 0 && table.has_checked_price(&market_name);
            row.monthly_trades = table.monthly_trades(&market_name);
            row.priceable = true;
            row.market_name = Some(market_name);
            row
        })
        .collect()
}

/// The market names a live pass would ask about for `row_ids`: owned, resolvable, unranked rows,
/// each name once. Sorted, so a pass is reproducible.
pub(crate) fn live_lookup_names(
    priced: &[CollectionRow],
    row_ids: &std::collections::HashSet<&str>,
) -> Vec<String> {
    let mut names: Vec<String> = priced
        .iter()
        .filter(|row| row_ids.contains(row.id.as_str()))
        .filter_map(|row| row.live_lookup_name().map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(category: Category, quantity: u32) -> CollectionRow {
        CollectionRow {
            id: "id".into(),
            name: "Name".into(),
            quantity,
            category: Some(category),
            ..CollectionRow::default()
        }
    }

    fn priced(quantity: u32, platinum: Option<u32>, trades: Option<u32>) -> CollectionRow {
        CollectionRow {
            platinum,
            monthly_trades: trades,
            ..row(Category::PrimePart, quantity)
        }
    }

    #[test]
    fn a_stack_is_worth_its_unit_price_times_what_is_owned() {
        assert_eq!(priced(3, Some(19), None).stack_value(), Some(57));
        assert_eq!(priced(3, None, None).stack_value(), None);
    }

    #[test]
    fn what_is_sellable_stops_at_what_the_market_takes_and_at_what_is_owned() {
        assert_eq!(priced(182, Some(2), Some(2)).sellable_value(0), Some(4));
        assert_eq!(priced(1, Some(19), Some(4)).sellable_value(0), Some(19));
    }

    #[test]
    fn what_nobody_traded_is_worth_nothing_and_what_is_unpriced_has_no_answer() {
        assert_eq!(priced(1, Some(240), None).sellable_value(0), Some(0));
        assert_eq!(priced(3, None, None).sellable_value(0), None);
        assert_eq!(priced(3, None, Some(9)).sellable_value(5), None);
    }

    #[test]
    fn a_stack_cheaper_than_the_floor_per_copy_is_dropped() {
        assert_eq!(priced(182, Some(2), Some(2)).sellable_value(5), Some(0));
        assert_eq!(priced(1, Some(19), Some(4)).sellable_value(5), Some(19));
        assert_eq!(priced(1, Some(5), Some(4)).sellable_value(5), Some(5));
    }

    #[test]
    fn the_rank_reads_against_its_ceiling_and_the_unranked_stack_says_nothing() {
        let bare = row(Category::Mod, 1);
        assert_eq!(bare.rank_label(), None);
        assert_eq!(bare.at_max_rank(), None);

        let mut part = row(Category::Mod, 1);
        part.rank = Some(7);
        part.max_rank = Some(10);
        assert_eq!(part.rank_label().as_deref(), Some("Rank 7/10"));
        assert_eq!(part.at_max_rank(), Some(false));
        part.rank = Some(10);
        assert_eq!(part.at_max_rank(), Some(true));
    }

    #[test]
    fn a_rank_with_no_known_ceiling_claims_none() {
        let mut riven = row(Category::Mod, 1);
        riven.rank = Some(3);
        assert_eq!(riven.rank_label().as_deref(), Some("Rank 3"));
        assert_eq!(riven.at_max_rank(), None);
    }

    #[test]
    fn unmastered_equipment_comes_first_and_what_earns_no_mastery_last() {
        let order = |category, mastered| {
            CollectionRow {
                mastered,
                ..row(category, 1)
            }
            .mastery_order()
        };
        assert_eq!(order(Category::Weapon, false), 0);
        assert_eq!(order(Category::Frame, false), 0);
        assert_eq!(order(Category::Companion, true), 1);
        assert_eq!(order(Category::Vehicle, true), 1);
        assert_eq!(order(Category::Mod, false), 2);
        assert_eq!(order(Category::PrimePart, false), 2);
        assert_eq!(order(Category::Relic, true), 2);
    }

    #[test]
    fn a_copy_installed_nowhere_is_found_and_never_guessed() {
        let held = |quantity, equipped| CollectionRow {
            equipped,
            ..row(Category::Mod, quantity)
        };
        assert!(held(3, Some(1)).has_unequipped_copy());
        assert!(held(2, Some(0)).has_unequipped_copy());
        assert!(!held(1, Some(1)).has_unequipped_copy());
        assert!(!held(0, Some(0)).has_unequipped_copy());
        assert!(!held(2, None).has_unequipped_copy());
    }

    #[test]
    fn only_the_unranked_stack_of_mods_and_arcanes_is_an_unranked_upgrade() {
        let mut item = row(Category::Mod, 1);
        assert!(item.is_unranked_upgrade());
        assert!(row(Category::Arcane, 1).is_unranked_upgrade());
        assert!(!row(Category::PrimePart, 1).is_unranked_upgrade());
        item.rank = Some(5);
        assert!(!item.is_unranked_upgrade());
    }

    #[test]
    fn a_copy_priced_at_or_over_the_floor_passes_and_nothing_unpriced_above_any() {
        assert!(priced(1, None, None).meets_min_price(0));
        assert!(priced(1, Some(0), None).meets_min_price(0));
        assert!(!priced(1, None, None).meets_min_price(3));
        assert!(!priced(1, Some(2), None).meets_min_price(3));
        assert!(priced(1, Some(3), None).meets_min_price(3));
    }

    #[test]
    fn artwork_is_the_canonical_url_of_the_image_name() {
        let mut item = row(Category::Weapon, 1);
        assert_eq!(item.image_url(), None);
        item.image_name = Some("Braton.png".into());
        assert_eq!(
            item.image_url().as_deref(),
            Some(
                "https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/Braton.png"
            )
        );
    }
}
