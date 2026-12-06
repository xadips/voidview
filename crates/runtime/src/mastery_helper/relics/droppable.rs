//! Which tracked parts can drop from any relic, independent of what the player owns.
use std::collections::{BTreeMap, BTreeSet};

use warframe_acquisition::{CatalogIndex, RelicDropTable, RelicRewardIndex};

use super::{RewardMatches, names, reward_matches};

/// Every non-Requiem relic table: the pinned index first, then catalogue tables for relics the
/// index lacks. This is the precedence of `relics::browse_with_catalog`. Duplicate records of one
/// relic that disagree are skipped, as in [`super::query`].
fn tables<'a>(
    catalog: &'a CatalogIndex,
    index: Option<&'a RelicRewardIndex>,
) -> Vec<&'a RelicDropTable> {
    let mut groups = BTreeMap::<&str, Vec<&RelicDropTable>>::new();
    for table in index.into_iter().flat_map(RelicRewardIndex::tables) {
        groups.entry(&table.path).or_default().push(table);
    }
    for (path, records) in catalog.relic_table_groups() {
        groups
            .entry(path)
            .or_insert_with(|| records.iter().collect());
    }
    groups
        .into_values()
        .filter_map(|records| {
            let (first, others) = records.split_first()?;
            others
                .iter()
                .all(|other| other.name == first.name && other.rewards == first.rewards)
                .then_some(*first)
        })
        .filter(|table| !table.name.starts_with("Requiem "))
        .collect()
}

/// Canonical component path to a reward label, for every part some relic unambiguously drops.
/// The label is the table's own spelling, so it matches what Relics Browse searches.
pub fn droppable_rewards(
    catalog: &CatalogIndex,
    index: Option<&RelicRewardIndex>,
) -> BTreeMap<String, String> {
    let names = names(catalog);
    let mut rewards = BTreeMap::<String, String>::new();
    for table in tables(catalog, index) {
        for reward in &table.rewards {
            let RewardMatches { targets, .. } =
                reward_matches(catalog, &table.path, &names, std::slice::from_ref(reward));
            for target in targets {
                rewards
                    .entry(target)
                    .and_modify(|label| {
                        if reward.name < *label {
                            label.clone_from(&reward.name);
                        }
                    })
                    .or_insert_with(|| reward.name.clone());
            }
        }
    }
    rewards
}

/// Canonical paths of the parts some relic can drop. Ownership is irrelevant, and a reward whose
/// identity is ambiguous, unknown, Forma, Kuva or a Riven Sliver never appears.
pub fn droppable(catalog: &CatalogIndex, index: Option<&RelicRewardIndex>) -> BTreeSet<String> {
    droppable_rewards(catalog, index).into_keys().collect()
}

#[cfg(test)]
mod tests;
