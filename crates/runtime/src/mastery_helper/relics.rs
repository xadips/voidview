//! Join owned relic drops to tracked mastery components without guessing identities.
use std::collections::{BTreeMap, BTreeSet};

use warframe_acquisition::{
    CatalogIndex, ComponentKind, RelicDrop, RelicDropTable, RelicRewardIndex,
};

use crate::collection::RelicHoldings;

mod droppable;
pub use droppable::{droppable, droppable_rewards};

/// One observed relic refinement that can drop a tracked component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Route {
    /// Exact catalogue identity, including the refinement.
    pub path: String,
    pub relic: String,
    pub image_name: Option<String>,
    /// Whether the catalogue name identifies a Browse group.
    pub navigable: bool,
    pub count: u32,
    /// False when the inventory section was only partially read.
    pub count_complete: bool,
}

/// Evidence for the absence and presence of routes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Availability {
    OwnershipUnavailable,
    DropDataUnavailable,
    Available {
        ownership_complete: bool,
        drop_data_complete: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Routes {
    pub availability: Availability,
    by_component: BTreeMap<String, Vec<Route>>,
    coverage_available: bool,
    // Each unresolved table may already contribute to some parts. Those parts cannot gain
    // another copy from that same relic, even if another reward row is unknown.
    unresolved_tables: BTreeMap<String, BTreeSet<String>>,
    unresolved_by_component: BTreeMap<String, BTreeSet<String>>,
}

impl Routes {
    pub fn for_component(&self, path: &str) -> &[Route] {
        self.by_component.get(path).map_or(&[], Vec::as_slice)
    }

    /// Owned relics whose unresolved rewards could add a route for this part.
    pub fn unresolved_for_component(&self, path: &str) -> Vec<&str> {
        self.unresolved_tables
            .iter()
            .filter(|(_, covered)| !covered.contains(path))
            .map(|(name, _)| name)
            .chain(self.unresolved_by_component.get(path).into_iter().flatten())
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn complete_for_component(&self, path: &str) -> bool {
        matches!(
            self.availability,
            Availability::Available {
                ownership_complete: true,
                ..
            }
        ) && self.coverage_available
            && !self
                .unresolved_tables
                .values()
                .any(|covered| !covered.contains(path))
            && !self
                .unresolved_by_component
                .get(path)
                .is_some_and(|tables| !tables.is_empty())
    }
}

/// Canonicalize only catalogue-declared component/blueprint aliases. In particular, an equipment
/// item's own blueprint is a different item from the built equipment consumed by a recipe.
fn canonical<'a>(catalog: &'a CatalogIndex, path: &'a str) -> &'a str {
    catalog.part_parent(path).map_or(path, |(_, slot)| {
        if slot.kind == ComponentKind::Part
            && slot
                .path
                .strip_suffix("Component")
                .is_some_and(|stem| path.strip_suffix("Blueprint") == Some(stem))
        {
            &slot.path
        } else {
            path
        }
    })
}

/// The catalogue's component slot for a raw Foundry ingredient or blueprint path. Foundry lines
/// and relic rewards describe the same part with different paths ("... Blueprint" against
/// "...Component"); lookups in [`Routes`] and [`droppable`] use this identity.
pub fn canonical_path<'a>(catalog: &'a CatalogIndex, path: &'a str) -> &'a str {
    canonical(catalog, path)
}

impl Routes {
    /// Owned relic routes for a raw item path, after [`canonical_path`].
    pub fn for_item(&self, catalog: &CatalogIndex, path: &str) -> &[Route] {
        self.for_component(canonical(catalog, path))
    }
}

fn names(catalog: &CatalogIndex) -> BTreeMap<String, BTreeSet<String>> {
    let mut names = BTreeMap::<String, BTreeSet<String>>::new();
    for (path, metadata) in catalog.items() {
        names
            .entry(metadata.name().to_owned())
            .or_default()
            .insert(canonical(catalog, path).to_owned());
    }
    names
}

fn complete_table(table: &RelicDropTable) -> bool {
    if table.rewards.is_empty() {
        return false;
    }
    let mut sum = 0.0;
    for reward in &table.rewards {
        let Some(chance) = reward.chance_percent else {
            return false;
        };
        if !chance.is_finite() || chance <= 0.0 || chance > 100.0 {
            return false;
        }
        sum += chance;
    }
    (sum - 100.0_f64).abs() <= 0.05
}

fn known_non_mastery_reward(name: &str) -> bool {
    let name = name
        .split_once("X ")
        .filter(|(count, _)| count.parse::<u32>().is_ok_and(|n| n > 0))
        .map_or(name, |(_, name)| name);
    matches!(name, "Forma Blueprint" | "Kuva" | "Riven Sliver")
}

struct RewardMatches {
    targets: BTreeSet<String>,
    ambiguous: BTreeSet<String>,
    unresolved_reward: bool,
    complete: bool,
}

fn reward_matches(
    catalog: &CatalogIndex,
    path: &str,
    names: &BTreeMap<String, BTreeSet<String>>,
    rewards: &[RelicDrop],
) -> RewardMatches {
    let mut targets = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    let mut unresolved_reward = false;
    let mut complete = true;
    for reward in rewards {
        if !reward
            .chance_percent
            .is_some_and(|chance| chance.is_finite() && chance > 0.0 && chance <= 100.0)
        {
            complete = false;
            continue;
        }
        if known_non_mastery_reward(&reward.name) {
            continue;
        }
        // The moving catalogue associates the reward label with an actual item path.
        // Trust it only when every supplied identity resolves, otherwise retain name evidence.
        if let Some(paths) = catalog.relic_reward_paths(path, &reward.name)
            && paths
                .iter()
                .all(|path| catalog.resolve(path).is_some() || catalog.part_parent(path).is_some())
        {
            let resolved: BTreeSet<_> = paths
                .iter()
                .map(|path| canonical(catalog, path).to_owned())
                .collect();
            if resolved.len() == 1 {
                targets.extend(resolved);
            } else {
                complete = false;
                ambiguous.extend(resolved);
            }
            continue;
        }
        let Some(paths) = names.get(&reward.name) else {
            complete = false;
            unresolved_reward = true;
            continue;
        };
        if paths.len() != 1 {
            complete = false;
            for path in paths {
                ambiguous.insert(path.clone());
            }
            continue;
        }
        targets.extend(paths.iter().cloned());
    }
    RewardMatches {
        targets,
        ambiguous,
        unresolved_reward,
        complete,
    }
}

/// Use every positively observed owned relic, independently of the planner's filters.
/// An unresolved relic or reward prevents claiming a complete set of routes.
pub fn query(
    catalog: &CatalogIndex,
    index: Option<&RelicRewardIndex>,
    holdings: Option<&RelicHoldings>,
) -> Routes {
    let Some(holdings) = holdings else {
        return Routes {
            availability: Availability::OwnershipUnavailable,
            by_component: BTreeMap::new(),
            coverage_available: false,
            unresolved_tables: BTreeMap::new(),
            unresolved_by_component: BTreeMap::new(),
        };
    };
    if !index.is_some_and(|index| !index.tables().is_empty()) && !catalog.has_relic_tables() {
        return Routes {
            availability: Availability::DropDataUnavailable,
            by_component: BTreeMap::new(),
            coverage_available: false,
            unresolved_tables: BTreeMap::new(),
            unresolved_by_component: BTreeMap::new(),
        };
    }
    let names = names(catalog);
    let mut tables = BTreeMap::<&str, Vec<&RelicDropTable>>::new();
    for table in index.into_iter().flat_map(RelicRewardIndex::tables) {
        tables.entry(&table.path).or_default().push(table);
    }
    let mut counts = BTreeMap::<&str, u32>::new();
    for row in holdings.rows.iter().filter(|row| row.quantity > 0) {
        let count = counts.entry(row.catalog_path()).or_default();
        *count = count.saturating_add(row.quantity);
    }
    let mut by_component = BTreeMap::<String, Vec<Route>>::new();
    let mut unresolved_tables = BTreeMap::<String, BTreeSet<String>>::new();
    let mut unresolved_by_component = BTreeMap::<String, BTreeSet<String>>::new();
    let coverage_available =
        index.is_some_and(|index| !index.tables().is_empty()) || catalog.has_relic_tables();
    let mut complete = coverage_available;
    for (path, count) in counts {
        let pinned = tables.get(path);
        let item_tables = catalog.relic_tables(path);
        let records: Vec<&RelicDropTable> = pinned
            .cloned()
            .unwrap_or_else(|| item_tables.iter().collect());
        let Some((table, other)) = records.split_first() else {
            let name = catalog.resolve(path).map_or(path, |item| item.name());
            if name.starts_with("Requiem ") {
                continue;
            }
            complete = false;
            unresolved_tables
                .entry(name.to_owned())
                .or_default()
                .clear();
            continue;
        };
        // Requiem relics contain Requiem mods, never Prime parts.
        if table.name.starts_with("Requiem ") {
            continue;
        }
        if other
            .iter()
            .any(|other| other.name != table.name || other.rewards != table.rewards)
            || table.name.trim().is_empty()
        {
            complete = false;
            unresolved_tables
                .entry(table.name.clone())
                .or_default()
                .clear();
            continue;
        }
        let refinement_known = [" Intact", " Exceptional", " Flawless", " Radiant", " Relic"]
            .iter()
            .any(|suffix| table.name.ends_with(suffix));
        complete &= refinement_known;
        let table_complete = complete_table(table);
        complete &= table_complete;
        let RewardMatches {
            targets,
            ambiguous,
            unresolved_reward,
            complete: rewards_complete,
        } = reward_matches(catalog, path, &names, &table.rewards);
        complete &= rewards_complete;
        if !table_complete || !refinement_known || unresolved_reward {
            unresolved_tables
                .entry(table.name.clone())
                .and_modify(|covered| covered.retain(|path| targets.contains(path)))
                .or_insert_with(|| targets.clone());
        }
        for path in ambiguous.difference(&targets) {
            unresolved_by_component
                .entry(path.clone())
                .or_default()
                .insert(table.name.clone());
        }
        for component in targets {
            by_component.entry(component).or_default().push(Route {
                path: path.to_owned(),
                relic: if refinement_known {
                    table.name.clone()
                } else {
                    format!("{} (refinement unknown)", table.name)
                },
                image_name: table.image_name.clone(),
                navigable: refinement_known,
                count,
                count_complete: holdings.absence_known,
            });
        }
    }
    for routes in by_component.values_mut() {
        routes.sort_by(|a, b| a.relic.cmp(&b.relic));
    }
    Routes {
        availability: Availability::Available {
            ownership_complete: holdings.absence_known,
            drop_data_complete: complete,
        },
        by_component,
        coverage_available,
        unresolved_tables,
        unresolved_by_component,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionRow;

    const FRAME: &str = "/Lotus/Powersuits/Test/TestPrime";
    const CHASSIS: &str = "/Lotus/Types/Recipes/TestPrimeChassisComponent";
    const FRAME_BP: &str = "/Lotus/Types/Recipes/TestPrimeBlueprint";
    const BLADE: &str = "/Lotus/Types/Recipes/TestGunPrimeBlade";
    const RELIC: &str = "/Lotus/Types/Game/Projections/A1Bronze";
    const RADIANT: &str = "/Lotus/Types/Game/Projections/A1Gold";

    fn catalog(collision: bool) -> CatalogIndex {
        let mut items = serde_json::json!([
          {"uniqueName":FRAME,"name":"Test Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
            {"uniqueName":FRAME_BP,"name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":CHASSIS,"name":"Chassis","tradable":true,"ducats":15}]},
          {"uniqueName":"/Lotus/Weapons/TestGunPrime","name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":BLADE,"name":"Blade","itemCount":2,"tradable":true,"ducats":15}]}
        ]);
        if collision {
            items.as_array_mut().unwrap().push(serde_json::json!({
                "uniqueName":"/Lotus/Types/Other", "name":"Test Prime Chassis Blueprint"
            }));
        }
        CatalogIndex::from_wfcd_json(items.to_string().as_bytes()).unwrap()
    }

    fn index() -> RelicRewardIndex {
        RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":50,"item":{"name":"Test Prime Chassis Blueprint"}},
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Gold","name":"Lith A1 Radiant","rewards":[
            {"chance":50,"item":{"name":"Test Prime Blueprint"}},
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}}]}
        ]"#,
        )
        .unwrap()
    }

    fn holdings(complete: bool, paths: &[(&str, u32)]) -> RelicHoldings {
        RelicHoldings {
            absence_known: complete,
            rows: paths
                .iter()
                .map(|(path, count)| CollectionRow {
                    id: (*path).into(),
                    quantity: *count,
                    ..Default::default()
                })
                .collect::<Vec<_>>()
                .into(),
        }
    }

    #[test]
    fn same_owned_relic_offers_alternatives_and_refinements_without_allocating_copies() {
        let catalog = catalog(false);
        let index = index();
        let owned = holdings(true, &[(RELIC, 1), (RADIANT, 2)]);
        let routes = query(&catalog, Some(&index), Some(&owned));
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: true,
            }
        );
        assert_eq!(
            routes.for_component(CHASSIS),
            &[Route {
                path: RELIC.into(),
                relic: "Lith A1 Intact".into(),
                image_name: None,
                navigable: true,
                count: 1,
                count_complete: true,
            }]
        );
        // The recipe needs two Blades; routes describe each owned relic, not a joint allocation.
        assert_eq!(
            catalog
                .recipe("/Lotus/Weapons/TestGunPrime")
                .unwrap()
                .components
                .iter()
                .find(|slot| slot.path == BLADE)
                .unwrap()
                .per_build,
            2
        );
        assert_eq!(routes.for_component(BLADE).len(), 2);
        assert_eq!(routes.for_component(BLADE)[0].count, 1);
        assert_eq!(routes.for_component(BLADE)[1].count, 2);
        assert_eq!(routes.for_component(FRAME_BP)[0].relic, "Lith A1 Radiant");
        assert!(
            routes.for_component(FRAME).is_empty(),
            "a whole item is not its blueprint"
        );
    }

    #[test]
    fn ambiguous_names_and_unresolved_owned_relics_remain_incomplete() {
        let index = index();
        let catalog = catalog(true);
        let owned = holdings(
            false,
            &[(RELIC, 2), ("/Lotus/Types/Game/Projections/Missing", 1)],
        );
        let routes = query(&catalog, Some(&index), Some(&owned));
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: false,
                drop_data_complete: false,
            }
        );
        assert!(routes.for_component(CHASSIS).is_empty());
        assert_eq!(routes.for_component(BLADE)[0].count, 2);
        assert!(!routes.for_component(BLADE)[0].count_complete);
    }

    #[test]
    fn unavailable_inputs_and_unresolved_drops_are_distinct_from_no_routes() {
        let catalog = catalog(false);
        let index = index();
        let owned = holdings(true, &[(RELIC, 1)]);
        assert_eq!(
            query(&catalog, Some(&index), None).availability,
            Availability::OwnershipUnavailable
        );
        assert_eq!(
            query(&catalog, None, Some(&owned)).availability,
            Availability::DropDataUnavailable
        );
        let empty = holdings(true, &[]);
        assert_eq!(
            query(&catalog, Some(&index), Some(&empty)).availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: true
            }
        );
        let no_tables = RelicRewardIndex::from_wfcd_json(b"[]").unwrap();
        assert_eq!(
            query(&catalog, Some(&no_tables), Some(&empty)).availability,
            Availability::DropDataUnavailable
        );
        let incomplete = RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}},
            {"chance":50,"item":{"name":"Unknown Drop"}}]}
        ]"#,
        )
        .unwrap();
        let routes = query(&catalog, Some(&incomplete), Some(&owned));
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: false,
            }
        );
        assert_eq!(routes.for_component(BLADE).len(), 1);
        assert!(routes.for_component(CHASSIS).is_empty());
    }

    #[test]
    fn conflicting_duplicate_tables_are_not_joined() {
        let catalog = catalog(false);
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[{"chance":100,"item":{"name":"Test Gun Prime Blade"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[{"chance":100,"item":{"name":"Test Prime Blueprint"}}]}
        ]"#).unwrap();
        let routes = query(&catalog, Some(&index), Some(&holdings(true, &[(RELIC, 1)])));
        assert!(routes.for_component(BLADE).is_empty());
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: false,
            }
        );
    }

    #[test]
    fn zero_or_unknown_chance_cannot_claim_a_route() {
        let catalog = catalog(false);
        let index = RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":0,"item":{"name":"Test Gun Prime Blade"}},
            {"item":{"name":"Test Prime Blueprint"}},
            {"chance":100,"item":{"name":"2X Forma Blueprint"}}]}
        ]"#,
        )
        .unwrap();
        let routes = query(&catalog, Some(&index), Some(&holdings(true, &[(RELIC, 1)])));
        assert!(routes.for_component(BLADE).is_empty());
        assert!(routes.for_component(FRAME_BP).is_empty());
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: false,
            }
        );
    }

    #[test]
    fn known_forma_drops_do_not_obscure_complete_relic_data() {
        let catalog = catalog(false);
        let index = RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}},
            {"chance":50,"item":{"name":"2X Forma Blueprint"}}]}
        ]"#,
        )
        .unwrap();
        let routes = query(&catalog, Some(&index), Some(&holdings(true, &[(RELIC, 1)])));
        assert_eq!(routes.for_component(BLADE).len(), 1);
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: true,
            }
        );
    }

    #[test]
    fn moving_catalogue_supplies_missing_refinement_with_cached_pinned_fallback() {
        let moving_catalog = CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Weapons/TestGunPrime","name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlade","name":"Blade","tradable":true,"ducats":15}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/NewBronze","name":"Axi C12 Intact","type":"Relic","category":"Relics","rewards":[
            {"chance":100,"item":{"name":"Test Gun Prime Blade"}}]}
        ]"#).unwrap();
        let index = index();
        let owned = holdings(true, &[("/Lotus/Types/Game/Projections/NewBronze", 3)]);
        let routes = query(&moving_catalog, Some(&index), Some(&owned));
        assert_eq!(routes.for_component(BLADE)[0].count, 3);
        assert_eq!(routes.for_component(BLADE)[0].relic, "Axi C12 Intact");
        assert!(routes.for_component(BLADE)[0].navigable);
        assert!(routes.complete_for_component(BLADE));
        // The moving catalogue also works if the separate pinned source is unavailable.
        assert_eq!(
            query(&moving_catalog, None, Some(&owned)).for_component(BLADE)[0].count,
            3
        );
        // A stale item catalogue lacking rewards still leaves the pinned source usable.
        let old_catalog = catalog(false);
        let old_owned = holdings(true, &[(RELIC, 2)]);
        assert_eq!(
            query(&old_catalog, Some(&index), Some(&old_owned)).for_component(BLADE)[0].count,
            2
        );
    }

    #[test]
    fn unrelated_requiem_and_ambiguous_reward_do_not_taint_other_parts() {
        let catalog = catalog(true);
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}},
            {"chance":50,"item":{"name":"Test Prime Chassis Blueprint"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/Eterna","name":"Requiem Eterna Relic","rewards":[
            {"chance":9.5,"item":{"name":"Lohk"}}, {"chance":9.5,"item":{"name":"Xata"}}]}
        ]"#).unwrap();
        let owned = holdings(
            true,
            &[(RELIC, 2), ("/Lotus/Types/Game/Projections/Eterna", 8)],
        );
        let routes = query(&catalog, Some(&index), Some(&owned));
        assert_eq!(routes.for_component(BLADE)[0].count, 2);
        assert!(routes.complete_for_component(BLADE));
        assert!(!routes.complete_for_component(CHASSIS));
        assert_eq!(
            routes.unresolved_for_component(CHASSIS),
            vec!["Lith A1 Intact"]
        );
        assert!(routes.unresolved_for_component(BLADE).is_empty());
    }

    #[test]
    fn unknown_table_is_identified_and_can_affect_any_part() {
        let catalog = catalog(false);
        let index = index();
        let owned = holdings(
            true,
            &[(RELIC, 2), ("/Lotus/Types/Game/Projections/Missing", 1)],
        );
        let routes = query(&catalog, Some(&index), Some(&owned));
        assert_eq!(routes.for_component(BLADE)[0].count, 2);
        assert!(!routes.complete_for_component(BLADE));
        assert_eq!(
            routes.unresolved_for_component(BLADE),
            vec!["/Lotus/Types/Game/Projections/Missing"]
        );
    }

    #[test]
    fn unknown_reward_cannot_add_an_already_counted_relic_twice() {
        let catalog = catalog(false);
        let index = RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","rewards":[
            {"chance":50,"item":{"name":"Test Gun Prime Blade"}},
            {"chance":50,"item":{"name":"Unidentified Reward"}}]}
        ]"#,
        )
        .unwrap();
        let routes = query(&catalog, Some(&index), Some(&holdings(true, &[(RELIC, 3)])));
        assert_eq!(routes.for_component(BLADE)[0].count, 3);
        assert!(routes.complete_for_component(BLADE));
        assert_eq!(
            routes.unresolved_for_component(CHASSIS),
            vec!["Lith A1 Intact"]
        );
    }

    #[test]
    fn item_catalogue_reward_identity_resolves_unfamiliar_labels() {
        let moving = CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Weapons/TestGunPrime","name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlade","name":"Blade","tradable":true,"ducats":15}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","type":"Relic","category":"Relics","rewards":[
            {"chance":100,"item":{"name":"Unfamiliar Blade Label","uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlade"}}]}
        ]"#).unwrap();
        let routes = query(&moving, None, Some(&holdings(true, &[(RELIC, 2)])));
        assert_eq!(routes.for_component(BLADE)[0].count, 2);
        assert!(routes.complete_for_component(BLADE));
    }

    #[test]
    fn a_missing_refinement_is_shown_as_unknown() {
        let catalog = catalog(false);
        let index = RelicRewardIndex::from_wfcd_json(
            br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1","rewards":[
            {"chance":100,"item":{"name":"Test Gun Prime Blade"}}]}
        ]"#,
        )
        .unwrap();
        let routes = query(&catalog, Some(&index), Some(&holdings(true, &[(RELIC, 1)])));
        assert_eq!(
            routes.for_component(BLADE)[0].relic,
            "Lith A1 (refinement unknown)"
        );
        assert!(!routes.for_component(BLADE)[0].navigable);
        assert_eq!(
            routes.availability,
            Availability::Available {
                ownership_complete: true,
                drop_data_complete: false,
            }
        );
    }
}
