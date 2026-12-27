//! Duplicate eligibility uses rank-zero spare mods without pooling their quantities.
use std::collections::HashSet;

use warframe_domain::Category;

use crate::collection::CollectionRow;

pub(super) struct ModRanks<'a>(HashSet<&'a str>);

impl<'a> ModRanks<'a> {
    pub(super) fn new(rows: &'a [CollectionRow], enabled: bool) -> Self {
        let mut ranked = HashSet::new();
        if enabled {
            ranked.extend(
                rows.iter()
                    .filter(|row| {
                        row.category == Some(Category::Mod)
                            && row.quantity > 0
                            && row.rank.is_some_and(|rank| rank > 0)
                    })
                    .map(CollectionRow::catalog_path),
            );
        }
        Self(ranked)
    }

    pub(super) fn includes(&self, row: &CollectionRow, enabled: bool) -> bool {
        let spare = row.category == Some(Category::Mod)
            && row.rank.unwrap_or(0) == 0
            && self.0.contains(row.catalog_path());
        row.quantity > 0 && (!enabled || row.quantity >= 2 || spare)
    }
}
