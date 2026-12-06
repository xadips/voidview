//! Filtering, sorting, paging and totals over rows as pure functions without a runtime.
//!
//! The query a consumer sends is what it asked for; the effective filters are what applies.
//! The two differ when a control is hidden: ownership filters and spare need a verified
//! inventory, and unequipped needs a read that counted installed copies. A hidden control must
//! stop filtering the moment it disappears, so the effective filters are recomputed from the
//! current policy and rows rather than remembered.

use std::cmp::Ordering;
use std::collections::HashMap;

use warframe_domain::Category;

use super::rows::category_key;
use super::{ChecklistGroup, CollectionRow};

pub const PAGE_SIZE: usize = 48;

/// The minimum-price steps, per copy. Each cuts off a band of a real account's held mods: 47 sit
/// under 3p, 328 at 3-4p, 299 at 5-9p, 104 at 10-19p and 41 at 20p or more. The last step is
/// where the Settings price floor stops, and for the same reason.
pub const MIN_PRICE_STEPS: [u32; 5] = [0, 3, 5, 10, 20];

/// The highest price floor the sellable total honours.
pub const MAX_PRICE_FLOOR: u32 = 20;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Ownership {
    #[default]
    All,
    Owned,
    Mastered,
    Missing,
    /// Has a price.
    Tradeable,
}

/// Independent checklist mastery filter; ignored for holdings-only queries.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MasteryFilter {
    #[default]
    All,
    Mastered,
    Unmastered,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Sort {
    #[default]
    NameAsc,
    QuantityDesc,
    CategoryAsc,
    MasteryAsc,
    PlatinumDesc,
    /// Offered only while ducat values are shown; otherwise the query falls back to platinum.
    DucatsDesc,
}

/// What a consumer asks of the collection. Everything but `page`, `price_floor` and
/// `show_ducats` is a filter or a sort: changing one resets the page to the first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectionQuery {
    /// Include classified catalogue entries without a holding, for the Collection checklist.
    pub catalogue: bool,
    /// Case-insensitive substring of the name, trimmed.
    pub search: String,
    /// `None` is every category.
    pub category: Option<Category>,
    /// Optional display group for catalogue checklist queries.
    pub checklist_group: Option<ChecklistGroup>,
    /// Ignored unless the inventory is verified (a mode that reads it).
    pub ownership: Ownership,
    /// Applied only to verified catalogue checklist evidence.
    pub mastery: MasteryFilter,
    /// Two or more copies. Ignored unless the inventory is verified.
    pub spare_only: bool,
    /// A copy installed in no build. Ignored unless verified and the read counted installed copies.
    pub unequipped_only: bool,
    pub unranked_only: bool,
    /// Per copy; snapped down to one of [`MIN_PRICE_STEPS`].
    pub min_price: u32,
    pub sort: Sort,
    /// From 1; clamped to the pages that exist.
    pub page: usize,
    /// The Settings price floor the sellable total counts from; at most [`MAX_PRICE_FLOOR`].
    pub price_floor: u32,
    /// Whether ducat values are on screen. Hiding them retires the ducat sort.
    pub show_ducats: bool,
}

impl Default for CollectionQuery {
    fn default() -> Self {
        Self {
            catalogue: false,
            search: String::new(),
            category: None,
            checklist_group: None,
            ownership: Ownership::All,
            mastery: MasteryFilter::All,
            spare_only: false,
            unequipped_only: false,
            unranked_only: false,
            min_price: 0,
            sort: Sort::NameAsc,
            page: 1,
            price_floor: 0,
            show_ducats: false,
        }
    }
}

impl CollectionQuery {
    /// The query with every value inside what the UI can express. The ducat sort is retired with
    /// the ducat values: you can only sort by what is on screen, and the chip moves to platinum
    /// rather than leaving an invisible criterion reorder the register.
    pub fn normalized(mut self) -> Self {
        if self.catalogue {
            self.spare_only = false;
            self.unequipped_only = false;
            self.unranked_only = false;
            self.min_price = 0;
            self.sort = Sort::NameAsc;
            self.show_ducats = false;
            match self.ownership {
                Ownership::Mastered => {
                    self.ownership = Ownership::All;
                    self.mastery = MasteryFilter::Mastered;
                }
                Ownership::Tradeable => self.ownership = Ownership::All,
                _ => {}
            }
        }
        if !self.catalogue {
            self.checklist_group = None;
        }
        self.min_price = MIN_PRICE_STEPS
            .into_iter()
            .rev()
            .find(|step| *step <= self.min_price)
            .unwrap_or(0);
        self.price_floor = self.price_floor.min(MAX_PRICE_FLOOR);
        self.page = self.page.max(1);
        if !self.show_ducats && self.sort == Sort::DucatsDesc {
            self.sort = Sort::PlatinumDesc;
        }
        self
    }
}

#[cfg(test)]
mod normalization_boundary_tests {
    use super::*;

    #[test]
    fn catalogue_normalizes_trade_filters_without_changing_holdings_queries() {
        let query = CollectionQuery {
            ownership: Ownership::Mastered,
            spare_only: true,
            unequipped_only: true,
            unranked_only: true,
            min_price: 10,
            sort: Sort::PlatinumDesc,
            ..CollectionQuery::default()
        };
        let holdings = query.clone().normalized();
        assert!(holdings.spare_only && holdings.unequipped_only && holdings.unranked_only);
        assert_eq!(holdings.min_price, 10);
        assert_eq!(holdings.ownership, Ownership::Mastered);
        let catalogue = CollectionQuery {
            catalogue: true,
            ..query
        }
        .normalized();
        assert!(!catalogue.spare_only && !catalogue.unequipped_only && !catalogue.unranked_only);
        assert_eq!(catalogue.min_price, 0);
        assert_eq!(catalogue.ownership, Ownership::All);
        assert_eq!(catalogue.mastery, MasteryFilter::Mastered);
        assert_eq!(catalogue.sort, Sort::NameAsc);
    }
}

/// The filters that apply, and so what changing the page must not reset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Effective {
    catalogue: bool,
    search: String,
    category: Option<Category>,
    checklist_group: Option<ChecklistGroup>,
    ownership: Ownership,
    mastery: MasteryFilter,
    spare: bool,
    unequipped: bool,
    unranked_only: bool,
    min_price: u32,
    sort: Sort,
}

impl Effective {
    pub(crate) fn new(query: &CollectionQuery, verified: bool, equip_known: bool) -> Self {
        Self {
            catalogue: query.catalogue,
            search: query.search.trim().to_lowercase(),
            category: query.category,
            checklist_group: query.checklist_group,
            ownership: if verified {
                query.ownership
            } else {
                Ownership::All
            },
            mastery: if verified && query.catalogue {
                query.mastery
            } else {
                MasteryFilter::All
            },
            spare: query.spare_only && verified,
            unequipped: query.unequipped_only && verified && equip_known,
            unranked_only: query.unranked_only,
            min_price: query.min_price,
            sort: query.sort,
        }
    }
}

/// Per-row keys built once per row set, so a query compares integers and borrowed strings rather
/// than lowercasing a name per comparison.
#[derive(Debug, Default)]
pub(crate) struct RowIndex {
    lower_names: Vec<String>,
    /// Each row's position in name order; ties are settled by exact name, then id, so every sort
    /// is total.
    name_rank: Vec<u32>,
    name_order: Vec<u32>,
    duplicates: Vec<bool>,
}

fn duplicate_key(row: &CollectionRow) -> Option<(Category, &str)> {
    let category = row.category?;
    if !matches!(category, Category::Mod | Category::Arcane)
        || row.catalog_path().contains("/Randomized/")
        || row
            .id
            .split_once('#')
            .is_some_and(|(_, suffix)| suffix.parse::<u32>().is_err())
    {
        return None;
    }
    Some((category, row.catalog_path()))
}

impl RowIndex {
    pub(crate) fn new(rows: &[CollectionRow]) -> Self {
        let lower_names: Vec<String> = rows.iter().map(|row| row.name.to_lowercase()).collect();
        let mut order: Vec<u32> = (0..rows.len() as u32).collect();
        order.sort_unstable_by(|a, b| {
            let (a, b) = (*a as usize, *b as usize);
            lower_names[a]
                .cmp(&lower_names[b])
                .then_with(|| rows[a].name.cmp(&rows[b].name))
                .then_with(|| rows[a].id.cmp(&rows[b].id))
        });
        let mut name_rank = vec![0; rows.len()];
        for (rank, &row) in order.iter().enumerate() {
            name_rank[row as usize] = rank as u32;
        }
        let duplicates = duplicate_flags(rows);
        Self {
            lower_names,
            name_rank,
            name_order: order,
            duplicates,
        }
    }
}

pub(crate) fn duplicate_flags(rows: &[CollectionRow]) -> Vec<bool> {
    // Only ranked catalogue identities may span rows. Rivens are individual rolls and
    // relic refinements have distinct identities; neither is grouped by display name.
    let mut counts = HashMap::<(Category, &str), u64>::new();
    for row in rows.iter().filter(|row| row.quantity > 0) {
        if let Some(key) = duplicate_key(row) {
            *counts.entry(key).or_default() += u64::from(row.quantity);
        }
    }
    rows.iter()
        .map(|row| {
            row.quantity > 0
                && (row.quantity >= 2 || duplicate_key(row).is_some_and(|key| counts[&key] >= 2))
        })
        .collect()
}

/// Whether the last inventory read counted installed copies. A read counts every row it can or
/// none, so one count settles it.
pub(crate) fn has_equip_data(rows: &[CollectionRow]) -> bool {
    rows.iter().any(|row| row.equipped.is_some())
}

/// Indices of the matching rows in display order.
pub(crate) fn select(rows: &[CollectionRow], index: &RowIndex, filters: &Effective) -> Vec<u32> {
    let is_match = |i: u32| {
        let i = i as usize;
        matches(
            &rows[i],
            &index.lower_names[i],
            index.duplicates[i],
            filters,
        )
    };
    let mut matching: Vec<u32> = if filters.sort == Sort::NameAsc {
        index
            .name_order
            .iter()
            .copied()
            .filter(|&i| is_match(i))
            .collect()
    } else {
        (0..rows.len() as u32).filter(|&i| is_match(i)).collect()
    };
    let rank = |i: u32| index.name_rank[i as usize];
    let row = |i: u32| &rows[i as usize];
    match filters.sort {
        Sort::NameAsc => {}
        Sort::QuantityDesc => matching.sort_unstable_by(|&a, &b| {
            row(b)
                .quantity
                .cmp(&row(a).quantity)
                .then_with(|| rank(a).cmp(&rank(b)))
        }),
        Sort::CategoryAsc => matching.sort_unstable_by(|&a, &b| {
            category_order(row(a), row(b)).then_with(|| rank(a).cmp(&rank(b)))
        }),
        Sort::MasteryAsc => matching.sort_unstable_by(|&a, &b| {
            row(a)
                .mastery_order()
                .cmp(&row(b).mastery_order())
                .then_with(|| rank(a).cmp(&rank(b)))
        }),
        // An unpriced row sorts below a price of zero.
        Sort::PlatinumDesc => matching.sort_unstable_by(|&a, &b| {
            row(b)
                .platinum
                .cmp(&row(a).platinum)
                .then_with(|| rank(a).cmp(&rank(b)))
        }),
        Sort::DucatsDesc => matching.sort_unstable_by(|&a, &b| {
            row(b)
                .ducats
                .cmp(&row(a).ducats)
                .then_with(|| rank(a).cmp(&rank(b)))
        }),
    }
    matching
}

/// A row with no category sorts after every named one.
fn category_order(a: &CollectionRow, b: &CollectionRow) -> Ordering {
    match (a.category, b.category) {
        (Some(a), Some(b)) => category_key(a).cmp(category_key(b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn matches(row: &CollectionRow, lower_name: &str, duplicate: bool, filters: &Effective) -> bool {
    (filters.search.is_empty() || lower_name.contains(&filters.search))
        && filters
            .category
            .is_none_or(|category| row.category == Some(category))
        && filters
            .checklist_group
            .is_none_or(|group| row.checklist_group == group)
        && match filters.ownership {
            Ownership::All => true,
            Ownership::Owned => {
                if filters.catalogue {
                    row.checklist_ownership == super::ChecklistOwnership::Owned
                } else {
                    row.quantity > 0
                }
            }
            Ownership::Mastered => {
                if filters.catalogue {
                    row.checklist_mastery == super::ChecklistMastery::Mastered
                } else {
                    row.mastered
                }
            }
            Ownership::Missing => {
                if filters.catalogue {
                    row.checklist_ownership == super::ChecklistOwnership::Unowned
                } else {
                    row.quantity == 0
                }
            }
            Ownership::Tradeable => row.platinum.is_some(),
        }
        && match filters.mastery {
            MasteryFilter::All => true,
            MasteryFilter::Mastered => row.checklist_mastery == super::ChecklistMastery::Mastered,
            MasteryFilter::Unmastered => {
                row.checklist_mastery == super::ChecklistMastery::Unmastered
            }
        }
        && (!filters.spare || duplicate)
        && (!filters.unequipped || row.has_unequipped_copy())
        && (!filters.unranked_only || row.is_unranked_upgrade())
        && row.meets_min_price(filters.min_price)
}

/// The collection's ownership, mastery and exchange-value bands, over every row whatever the
/// filters say.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CollectionTotals {
    pub mastery_eligible: usize,
    pub mastered: usize,
    pub owned: usize,
    pub missing: usize,
    pub priced: usize,
    pub worth: u64,
    /// What the market buys in a month, at `price_floor` and over.
    pub sellable: u64,
    pub sellable_count: usize,
    /// What the whole ducat holding would bank at Baro's: a posted price, so only copies held
    /// count, and a missing part's reading stays on its card.
    pub ducats_at_stake: u64,
}

pub fn totals(rows: &[CollectionRow], price_floor: u32) -> CollectionTotals {
    let mut totals = CollectionTotals::default();
    for row in rows {
        if row.earns_mastery() {
            totals.mastery_eligible += 1;
            if row.mastered {
                totals.mastered += 1;
            }
        }
        if row.quantity > 0 {
            totals.owned += 1;
        } else {
            totals.missing += 1;
        }
        if row.platinum.is_some() {
            totals.priced += 1;
        }
        totals.worth += row.stack_value().unwrap_or(0);
        let sellable = row.sellable_value(price_floor).unwrap_or(0);
        totals.sellable += sellable;
        if sellable > 0 {
            totals.sellable_count += 1;
        }
        if row.quantity > 0
            && let Some(ducats) = row.ducats
        {
            totals.ducats_at_stake += u64::from(ducats) * u64::from(row.quantity);
        }
    }
    totals
}

pub fn page_count(matching: usize) -> usize {
    matching.div_ceil(PAGE_SIZE).max(1)
}

/// `page` from 1, held to the pages that exist.
pub fn clamp_page(page: usize, matching: usize) -> usize {
    page.max(1).min(page_count(matching))
}

/// The labels of a pager: the first and last page, and the neighbours of the current one.
pub fn page_numbers(current: usize, total: usize) -> Vec<usize> {
    let total = total.max(1);
    let current = current.clamp(1, total);
    if total <= 7 {
        return (1..=total).collect();
    }
    let edge = current <= 3 || current >= total - 2;
    let start = if current <= 3 {
        2
    } else if current >= total - 2 {
        total - 4
    } else {
        current - 2
    };
    let mut labels: Vec<usize> = std::iter::once(1)
        .chain(start..start + if edge { 4 } else { 5 })
        .chain(std::iter::once(total))
        .collect();
    labels.sort_unstable();
    labels.dedup();
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, category: Category, quantity: u32) -> CollectionRow {
        CollectionRow {
            id: id.into(),
            name: name.into(),
            quantity,
            category: Some(category),
            ..CollectionRow::default()
        }
    }

    fn run(rows: &[CollectionRow], query: &CollectionQuery) -> Vec<String> {
        let query = query.clone().normalized();
        let filters = Effective::new(&query, true, has_equip_data(rows));
        select(rows, &RowIndex::new(rows), &filters)
            .into_iter()
            .map(|i| rows[i as usize].id.clone())
            .collect()
    }

    #[test]
    fn checklist_ownership_and_mastery_are_independent_and_evidence_based() {
        use super::super::{ChecklistMastery as M, ChecklistOwnership as O};
        let make = |id, ownership, mastery| CollectionRow {
            checklist_ownership: ownership,
            checklist_mastery: mastery,
            ..row(id, id, Category::Weapon, u32::from(ownership == O::Owned))
        };
        let rows = [
            make("sold", O::Unowned, M::Mastered),
            make("held", O::Owned, M::Unmastered),
            make("unknown", O::Owned, M::Unknown),
            make("not-applicable", O::Owned, M::NotApplicable),
            make("ownership-unknown", O::Unknown, M::Mastered),
        ];
        let mut query = CollectionQuery {
            catalogue: true,
            ownership: Ownership::Missing,
            mastery: MasteryFilter::Mastered,
            ..Default::default()
        };
        assert_eq!(run(&rows, &query), ["sold"]);
        query.ownership = Ownership::Owned;
        query.mastery = MasteryFilter::Unmastered;
        assert_eq!(run(&rows, &query), ["held"]);
        query.ownership = Ownership::All;
        assert_eq!(run(&rows, &query), ["held"]);
        query.mastery = MasteryFilter::Mastered;
        assert_eq!(run(&rows, &query), ["ownership-unknown", "sold"]);
        query.search = "sold".into();
        query.category = Some(Category::Weapon);
        assert_eq!(run(&rows, &query), ["sold"]);
        query.category = Some(Category::Frame);
        assert!(run(&rows, &query).is_empty());
        let effective = Effective::new(&query, false, false);
        assert_eq!(effective.mastery, MasteryFilter::All);
        query.catalogue = false;
        let effective = Effective::new(&query, true, false);
        assert_eq!(effective.mastery, MasteryFilter::All);
    }

    #[test]
    fn duplicates_span_ranks_over_all_holdings_without_merging_rows() {
        let mut rows: Vec<_> = (0..50)
            .map(|i| row(&format!("/filler/{i}"), "Filler", Category::Resource, 1))
            .collect();
        let mut add = |id: &str, name: &str, category, quantity, price| {
            rows.push(CollectionRow {
                platinum: price,
                ..row(id, name, category, quantity)
            });
        };
        add(
            "/mod/continuity#10",
            "Primed Continuity",
            Category::Mod,
            1,
            Some(120),
        );
        add(
            "/mod/continuity",
            "Primed Continuity",
            Category::Mod,
            1,
            Some(15),
        );
        add("/arcane/a#5", "Arcane A", Category::Arcane, 1, Some(80));
        add("/arcane/a", "Arcane A", Category::Arcane, 1, Some(5));
        add("/mod/stack#3", "Stack", Category::Mod, 2, None);
        add("/mod/other", "Primed Continuity", Category::Mod, 1, Some(2));
        add("/mod/zero#1", "Zero", Category::Mod, 0, None);
        add("/mod/zero#2", "Zero", Category::Mod, 1, None);
        add("/relic/intact", "Relic", Category::Relic, 1, None);
        add("/relic/radiant", "Relic", Category::Relic, 1, None);
        add(
            "/Lotus/Upgrades/Mods/Randomized/Riven#1",
            "Riven",
            Category::Mod,
            1,
            None,
        );
        add(
            "/Lotus/Upgrades/Mods/Randomized/Riven#2",
            "Riven",
            Category::Mod,
            1,
            None,
        );
        let q = CollectionQuery {
            spare_only: true,
            sort: Sort::PlatinumDesc,
            ..Default::default()
        };
        assert_eq!(
            run(&rows, &q),
            [
                "/mod/continuity#10",
                "/arcane/a#5",
                "/mod/continuity",
                "/arcane/a",
                "/mod/stack#3"
            ]
        );
        let q = CollectionQuery {
            search: "continuity".into(),
            category: Some(Category::Mod),
            ownership: Ownership::Owned,
            ..q
        };
        assert_eq!(run(&rows, &q), ["/mod/continuity#10", "/mod/continuity"]);
    }

    #[test]
    fn a_page_holds_at_most_48_and_pages_are_counted() {
        assert_eq!(page_count(0), 1);
        assert_eq!(page_count(48), 1);
        assert_eq!(page_count(49), 2);
        assert_eq!(page_count(106), 3);
        assert_eq!(page_count(1000), 21);
    }

    #[test]
    fn an_invalid_page_is_clamped_to_one_that_exists() {
        assert_eq!(clamp_page(0, 1000), 1);
        assert_eq!(clamp_page(999, 1000), 21);
        assert_eq!(clamp_page(3, 106), 3);
        assert_eq!(clamp_page(5, 0), 1);
    }

    #[test]
    fn pager_labels_are_bounded() {
        assert_eq!(page_numbers(1, 21), [1, 2, 3, 4, 5, 21]);
        assert_eq!(page_numbers(11, 21), [1, 9, 10, 11, 12, 13, 21]);
        assert_eq!(page_numbers(21, 21), [1, 17, 18, 19, 20, 21]);
        assert_eq!(page_numbers(2, 5), [1, 2, 3, 4, 5]);
        assert_eq!(page_numbers(9, 0), [1]);
    }

    #[test]
    fn only_mastery_eligible_holdings_are_partitioned_by_mastery_and_ownership() {
        let mut weapon = row("w", "W", Category::Weapon, 1);
        weapon.rank = Some(7);
        weapon.max_rank = Some(10);
        let rows = [
            CollectionRow {
                mastered: true,
                ..row("f", "F", Category::Frame, 1)
            },
            weapon,
            row("c", "C", Category::Companion, 0),
            CollectionRow {
                mastered: true,
                ..row("m", "M", Category::Mod, 3)
            },
        ];
        let totals = totals(&rows, 0);
        assert_eq!(
            (
                totals.mastery_eligible,
                totals.mastered,
                totals.owned,
                totals.missing
            ),
            (3, 1, 3, 1)
        );
    }

    #[test]
    fn only_priced_value_totals_and_the_sellable_floor_is_inclusive() {
        let part = |quantity, platinum, trades| CollectionRow {
            platinum,
            monthly_trades: trades,
            ..row("p", "P", Category::PrimePart, quantity)
        };
        let rows = [
            part(2, Some(4), Some(2)),
            part(3, Some(5), Some(2)),
            part(1, Some(7), Some(0)),
            part(4, None, None),
        ];
        let totals = totals(&rows, 5);
        assert_eq!(
            (
                totals.priced,
                totals.worth,
                totals.sellable,
                totals.sellable_count
            ),
            (3, 30, 10, 1)
        );
    }

    #[test]
    fn ducats_count_only_for_copies_held() {
        let part = |quantity, ducats| CollectionRow {
            ducats,
            ..row("p", "P", Category::PrimePart, quantity)
        };
        let rows = [part(2, Some(45)), part(0, Some(100)), part(3, None)];
        assert_eq!(totals(&rows, 0).ducats_at_stake, 90);
    }

    #[test]
    fn an_empty_collection_totals_zero() {
        assert_eq!(totals(&[], 5), CollectionTotals::default());
    }

    #[test]
    fn search_is_a_trimmed_case_insensitive_substring_of_the_name() {
        let rows = [
            row("a", "Serration", Category::Mod, 1),
            row("b", "Braton Prime", Category::Weapon, 1),
        ];
        let query = |search: &str| CollectionQuery {
            search: search.into(),
            ..CollectionQuery::default()
        };
        assert_eq!(run(&rows, &query("  RATI ")), ["a"]);
        assert_eq!(run(&rows, &query("")), ["b", "a"]);
        assert_eq!(run(&rows, &query("zzz")), Vec::<String>::new());
    }

    #[test]
    fn ownership_filters_pick_by_quantity_mastery_and_price() {
        let rows = [
            CollectionRow {
                platinum: Some(4),
                ..row("owned", "A", Category::Mod, 2)
            },
            CollectionRow {
                mastered: true,
                ..row("mastered", "B", Category::Weapon, 0)
            },
            row("missing", "C", Category::Weapon, 0),
        ];
        let by = |ownership| CollectionQuery {
            ownership,
            ..CollectionQuery::default()
        };
        assert_eq!(run(&rows, &by(Ownership::Owned)), ["owned"]);
        assert_eq!(run(&rows, &by(Ownership::Mastered)), ["mastered"]);
        assert_eq!(run(&rows, &by(Ownership::Missing)), ["mastered", "missing"]);
        assert_eq!(run(&rows, &by(Ownership::Tradeable)), ["owned"]);
    }

    #[test]
    fn category_spare_unranked_and_min_price_filters_combine() {
        let mut ranked = row("ranked", "B", Category::Mod, 3);
        ranked.rank = Some(5);
        let rows = [
            CollectionRow {
                platinum: Some(20),
                ..row("spare", "A", Category::Mod, 2)
            },
            ranked,
            CollectionRow {
                platinum: Some(20),
                ..row("one", "C", Category::Mod, 1)
            },
            row("part", "D", Category::PrimePart, 5),
        ];
        let query = CollectionQuery {
            category: Some(Category::Mod),
            spare_only: true,
            unranked_only: true,
            min_price: 20,
            ..CollectionQuery::default()
        };
        assert_eq!(run(&rows, &query), ["spare"]);
    }

    #[test]
    fn unequipped_needs_a_read_that_counted_installed_copies() {
        let rows = [
            CollectionRow {
                equipped: Some(1),
                ..row("some", "A", Category::Mod, 3)
            },
            CollectionRow {
                equipped: Some(1),
                ..row("all", "B", Category::Mod, 1)
            },
        ];
        let query = CollectionQuery {
            unequipped_only: true,
            ..CollectionQuery::default()
        };
        assert_eq!(run(&rows, &query), ["some"]);

        let uncounted = [
            row("x", "A", Category::Mod, 3),
            row("y", "B", Category::Mod, 1),
        ];
        assert_eq!(
            run(&uncounted, &query),
            ["x", "y"],
            "with no counts the toggle does not apply, so nothing is hidden by a guess"
        );
    }

    #[test]
    fn hidden_controls_stop_filtering() {
        let rows = [
            row("owned", "A", Category::Mod, 2),
            row("missing", "B", Category::Mod, 0),
        ];
        let query = CollectionQuery {
            ownership: Ownership::Owned,
            spare_only: true,
            ..CollectionQuery::default()
        };
        let filters = Effective::new(&query, false, true);
        let index = RowIndex::new(&rows);
        assert_eq!(select(&rows, &index, &filters), [0, 1]);
        assert_eq!(
            filters,
            Effective::new(&CollectionQuery::default(), false, true),
            "unverified, the ownership and spare asks are the same as no ask"
        );
    }

    #[test]
    fn every_sort_is_deterministic_and_breaks_ties_by_name_then_id() {
        let mut rows = vec![
            CollectionRow {
                platinum: Some(5),
                ducats: Some(15),
                ..row("3", "same", Category::PrimePart, 2)
            },
            CollectionRow {
                platinum: Some(5),
                ducats: Some(15),
                ..row("1", "same", Category::PrimePart, 2)
            },
            CollectionRow {
                platinum: Some(0),
                ..row("2", "Zed", Category::Frame, 9)
            },
            row("4", "alpha", Category::Mod, 0),
        ];
        let query = |sort| CollectionQuery {
            sort,
            show_ducats: true,
            ..CollectionQuery::default()
        };
        assert_eq!(run(&rows, &query(Sort::NameAsc)), ["4", "1", "3", "2"]);
        assert_eq!(run(&rows, &query(Sort::QuantityDesc)), ["2", "1", "3", "4"]);
        assert_eq!(run(&rows, &query(Sort::CategoryAsc)), ["2", "4", "1", "3"]);
        assert_eq!(run(&rows, &query(Sort::MasteryAsc)), ["2", "4", "1", "3"]);
        assert_eq!(
            run(&rows, &query(Sort::PlatinumDesc)),
            ["1", "3", "2", "4"],
            "a price of zero outranks no price"
        );
        assert_eq!(run(&rows, &query(Sort::DucatsDesc)), ["1", "3", "4", "2"]);

        rows.reverse();
        assert_eq!(
            run(&rows, &query(Sort::NameAsc)),
            ["4", "1", "3", "2"],
            "the order does not depend on the order the rows arrived in"
        );
    }

    #[test]
    fn the_ducat_sort_is_retired_when_ducats_are_hidden() {
        let hidden = CollectionQuery {
            sort: Sort::DucatsDesc,
            show_ducats: false,
            ..CollectionQuery::default()
        }
        .normalized();
        assert_eq!(hidden.sort, Sort::PlatinumDesc);
        let shown = CollectionQuery {
            sort: Sort::DucatsDesc,
            show_ducats: true,
            ..CollectionQuery::default()
        }
        .normalized();
        assert_eq!(shown.sort, Sort::DucatsDesc);
    }

    #[test]
    fn a_query_is_held_inside_what_the_ui_can_express() {
        let query = CollectionQuery {
            min_price: 9,
            price_floor: 99,
            page: 0,
            ..CollectionQuery::default()
        }
        .normalized();
        assert_eq!((query.min_price, query.price_floor, query.page), (5, 20, 1));
    }
}
