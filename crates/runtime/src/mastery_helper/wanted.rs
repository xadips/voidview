//! Whether a weapon part offered as a reward is still needed to build an unmastered weapon.
use std::collections::{BTreeMap, BTreeSet};

use warframe_acquisition::{CatalogIndex, CraftCatalog};

use super::{MissingComponent, Row, State, query};
use crate::collection::MasteryHelperHoldings;
use crate::slices::MasterySlice;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Want {
    /// The weapon is neither owned, building nor mastered, and this part is short.
    Needed,
    NotNeeded,
    /// The inventory or its coverage cannot settle it.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WeaponPart {
    /// The weapon and slot, such as `Sheev Heatsink`.
    pub name: String,
    pub want: Want,
}

/// The parts and blueprints of exactly one weapon among `paths`, and whether each is needed.
/// The inventory is read once however many paths there are.
pub fn weapon_parts<'p>(
    paths: impl IntoIterator<Item = &'p str>,
    mastery: &MasterySlice,
    catalog: &CatalogIndex,
    live: Option<&MasteryHelperHoldings>,
    crafting: Option<&CraftCatalog>,
) -> BTreeMap<&'p str, WeaponPart> {
    let owners = catalog.weapon_part_owners(&paths.into_iter().collect());
    if owners.is_empty() {
        return BTreeMap::new();
    }
    let checked = live.filter(|_| mastery.available).map(|live| {
        let parents: BTreeSet<&str> = owners
            .values()
            .map(|(recipe, _)| recipe.parent.as_str())
            .collect();
        let weapons = MasterySlice {
            available: true,
            items: mastery
                .items
                .iter()
                .filter(|item| parents.contains(item.catalog_path()))
                .cloned()
                .collect(),
            ..MasterySlice::default()
        };
        (live, query(&weapons, catalog, None, Some(live), crafting))
    });
    owners
        .into_iter()
        .map(|(path, (recipe, slot))| {
            let name = if slot.name.starts_with(&recipe.parent_name) {
                slot.name.clone()
            } else {
                format!("{} {}", recipe.parent_name, slot.name)
            };
            // The checklist holds no mastered equipment.
            let want = checked.as_ref().map_or(Want::Unknown, |(live, rows)| {
                rows.iter()
                    .find(|row| row.path == recipe.parent)
                    .map_or(Want::NotNeeded, |row| want(row, path, catalog, live))
            });
            (path, WeaponPart { name, want })
        })
        .collect()
}

fn want(row: &Row, path: &str, catalog: &CatalogIndex, live: &MasteryHelperHoldings) -> Want {
    match row.state {
        State::ToLevel | State::OwnedUnknown | State::InFoundry => return Want::NotNeeded,
        State::Unknown => return Want::Unknown,
        // A partly read history cannot show that a sold weapon was never mastered.
        State::Missing if !row.rank_complete => return Want::Unknown,
        State::Missing => {}
    }
    let part = row
        .components
        .iter()
        .flatten()
        .find(|component| component.path == path);
    match part.and_then(|part| part.missing.or_else(|| shortfall(part, catalog, live))) {
        Some(0) => Want::NotNeeded,
        Some(_) => Want::Needed,
        None => Want::Unknown,
    }
}

/// The helper settles shortfalls only for tradable parts, but inventory coverage also proves
/// that an untradable one, such as a Sheev part, is absent.
fn shortfall(
    part: &MissingComponent,
    catalog: &CatalogIndex,
    live: &MasteryHelperHoldings,
) -> Option<u32> {
    let absence_known = catalog
        .inventory_weapon_part_section(&part.path)
        .is_some_and(|section| live.facts.weapon_part_absence_known(section));
    part.held
        .filter(|_| absence_known && part.foundry_complete)
        .map(|held| {
            part.required
                .saturating_sub(held.saturating_add(part.in_foundry))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionRow;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use warframe_acquisition::InventoryJsonDecoder;

    const SHEEV: &str = "/Lotus/Weapons/Grineer/Melee/GrineerCombatKnife/GrineerCombatKnife";
    const BLUEPRINT: &str = "/Lotus/Types/Recipes/Weapons/GrineerCombatKnifeSortieBlueprint";
    const HEATSINK: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/GrineerCombatKnifeHeatsink";

    fn check(path: &str, tradable: bool, unmastered: bool, changes: Value) -> Option<WeaponPart> {
        let catalog = CatalogIndex::from_wfcd_json(
            json!([{
                "uniqueName": SHEEV, "name": "Sheev", "type": "Melee", "category": "Melee",
                "masterable": true, "components": [
                    {"uniqueName": BLUEPRINT, "name": "Blueprint", "tradable": tradable},
                    {"uniqueName": HEATSINK, "name": "Heatsink", "tradable": tradable}
                ]
            }])
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let crafting = CraftCatalog::from_export(
            json!({"ExportRecipes": [{
                "uniqueName": BLUEPRINT, "resultType": SHEEV, "num": 1,
                "consumeOnUse": true, "buildPrice": 1, "buildTime": 1, "ingredients": []
            }]})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let mut payload = json!({
            "LastInventorySync": 1, "Melee": [{"ItemType": "/Lotus/Weapons/Other"}],
            "XPInfo": [], "PendingRecipes": [],
            "MiscItems": [{"ItemType": "/Lotus/Types/Items/Research/ChemComponent", "ItemCount": 3}],
            "Recipes": [{"ItemType": "/Lotus/Types/Recipes/Weapons/OtherBlueprint", "ItemCount": 1}]
        });
        for (key, value) in changes.as_object().unwrap() {
            payload[key] = value.clone();
        }
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let live = MasteryHelperHoldings {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Arc::new(facts),
        };
        let mastery = MasterySlice {
            available: true,
            items: unmastered
                .then(|| CollectionRow {
                    id: SHEEV.to_owned(),
                    ..CollectionRow::default()
                })
                .into_iter()
                .collect(),
            ..MasterySlice::default()
        };
        weapon_parts([path], &mastery, &catalog, Some(&live), Some(&crafting)).remove(path)
    }

    #[test]
    fn only_a_part_short_for_an_unowned_unmastered_weapon_is_needed() {
        for tradable in [true, false] {
            let want = |path, unmastered, changes| {
                check(path, tradable, unmastered, changes)
                    .expect("a weapon part")
                    .want
            };
            assert_eq!(want(HEATSINK, true, json!({})), Want::Needed);
            assert_eq!(want(BLUEPRINT, true, json!({})), Want::Needed);
            assert_eq!(want(HEATSINK, false, json!({})), Want::NotNeeded);
            let held = json!({"MiscItems": [{"ItemType": HEATSINK, "ItemCount": 1}]});
            assert_eq!(want(HEATSINK, true, held.clone()), Want::NotNeeded);
            assert_eq!(want(BLUEPRINT, true, held), Want::Needed);
            let owned = json!({"Melee": [{"ItemType": SHEEV}]});
            assert_eq!(want(HEATSINK, true, owned), Want::NotNeeded);
            let building = json!({"PendingRecipes": [{"ItemType": BLUEPRINT, "ItemCount": 1}]});
            assert_eq!(want(HEATSINK, true, building), Want::NotNeeded);
            let unreadable = json!({"MiscItems": [{"ItemType": null}]});
            assert_eq!(want(HEATSINK, true, unreadable), Want::Unknown);
            for history in [json!(null), json!([{"ItemType": null}])] {
                let partial = json!({ "XPInfo": history });
                assert_eq!(want(HEATSINK, true, partial), Want::Unknown);
            }
        }
    }

    #[test]
    fn parts_take_the_weapon_name_and_resources_are_not_parts() {
        let part = check(HEATSINK, false, true, json!({})).unwrap();
        assert_eq!(part.name, "Sheev Heatsink");
        let resource = "/Lotus/Types/Items/Research/ChemComponent";
        assert_eq!(check(resource, false, true, json!({})), None);
    }
}
