use std::collections::BTreeMap;

use serde::Deserialize;
use warframe_domain::Category;

use super::model::{ChecklistCoverage, RankCap, RawEntry, RawInventory, validate_item_type};
use crate::CatalogIndex;

/// Keep only nonidentifying cap evidence from held rank-40 equipment copies.
pub(super) fn rank_caps(
    raw: &RawInventory,
    catalog: Option<&CatalogIndex>,
    coverage: &ChecklistCoverage,
) -> BTreeMap<String, RankCap> {
    use crate::InventoryWeaponSection;
    let Some(catalog) = catalog else {
        return BTreeMap::new();
    };
    let mut caps = BTreeMap::<String, RankCap>::new();
    let sections: [(&[serde_json::Value], bool, Option<InventoryWeaponSection>); 7] = [
        (
            &raw.mech_suits,
            raw.mech_suits.iter().all(|row| {
                RawEntry::deserialize(row).is_ok_and(|entry| {
                    validate_item_type(&entry.item_type)
                        && entry.item_count.is_none_or(|count| count >= 0)
                })
            }),
            None,
        ),
        (
            &raw.long_guns.rows,
            coverage.long_guns,
            Some(InventoryWeaponSection::LongGuns),
        ),
        (
            &raw.pistols.rows,
            coverage.pistols,
            Some(InventoryWeaponSection::Pistols),
        ),
        (
            &raw.melee.rows,
            coverage.melee,
            Some(InventoryWeaponSection::Melee),
        ),
        (
            &raw.space_guns.rows,
            coverage.space_guns,
            Some(InventoryWeaponSection::SpaceGuns),
        ),
        (
            &raw.space_melee.rows,
            coverage.space_melee,
            Some(InventoryWeaponSection::SpaceMelee),
        ),
        (
            &raw.sentinel_weapons.rows,
            coverage.sentinel_weapons,
            Some(InventoryWeaponSection::SentinelWeapons),
        ),
    ];
    for (rows, section_complete, section) in sections {
        for row in rows {
            let Ok(entry) = RawEntry::deserialize(row) else {
                continue;
            };
            if !validate_item_type(&entry.item_type)
                || entry.item_count.is_some_and(|count| count <= 0)
            {
                continue;
            }
            let Some(meta) = catalog.resolve(&entry.item_type) else {
                continue;
            };
            let expected_section = section.is_some()
                && meta.category() == Some(Category::Weapon)
                && catalog.inventory_weapon_section(&entry.item_type) == section;
            let mech = section.is_none() && meta.category() == Some(Category::Frame);
            if meta.max_rank() != 40 || !(expected_section || mech) {
                continue;
            }
            let polarized = row
                .get("Polarized")
                .and_then(serde_json::Value::as_u64)
                .and_then(|value| u32::try_from(value).ok());
            // DE's polarity mechanic raises these caps by two per Forma, up to rank 40.
            // https://www.warframe.com/en/patch-notes/switch/29-5-5
            let rank = 30 + 2 * polarized.unwrap_or(0).min(5);
            let complete = section_complete
                && polarized.is_some()
                && entry.item_count.is_none_or(|count| count == 1);
            caps.entry(entry.item_type)
                .and_modify(|cap| {
                    cap.rank = cap.rank.max(rank);
                    cap.complete &= complete;
                })
                .or_insert(RankCap { rank, complete });
        }
    }
    for cap in caps.values_mut() {
        // No unknown copy can improve on the maximum possible cap.
        cap.complete |= cap.rank == 40;
    }
    caps
}
