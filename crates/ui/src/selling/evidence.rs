//! Conservative inventory evidence joined by catalogue path.
use std::collections::{HashMap, HashSet};

use warframe_acquisition::{ComponentKind, mastery_rank};

#[derive(Clone, Debug)]
pub(crate) struct CraftRecipe {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ItemEvidence {
    pub reserve: Option<u32>,
    pub parent: Option<bool>,
    pub vault: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Evidence {
    pub recipes: Vec<CraftRecipe>,
    pub items: HashMap<String, ItemEvidence>,
    pub reserve_known: u64,
    pub reserve_complete: bool,
}

pub(crate) fn project(slices: &runtime::Slices, selected: &HashSet<String>) -> Evidence {
    let mut result = Evidence::default();
    let Some(catalog) = slices.collection.overlay_data.catalog.as_ref() else {
        return result;
    };
    // Reserve calculations require live holdings; parent badges may use the saved
    // inventory currently being browsed when no live holdings are available.
    let holdings = slices.collection.mastery_helper_holdings.as_ref();
    let parent_holdings = holdings.or(slices.collection.saved_mastery_helper_holdings.as_ref());
    let parent_quantity = quantities(parent_holdings);
    let no_live_quantity = HashMap::new();
    let quantity = if holdings.is_some() {
        &parent_quantity
    } else {
        &no_live_quantity
    };
    let mut routes: HashMap<String, HashMap<String, Option<bool>>> = HashMap::new();
    if let Some(relics) = &slices.collection.relic_catalog {
        for table in relics.index.tables() {
            for reward in &table.rewards {
                if let Some(path) = catalog.unique_part_path_for_reward(&reward.name) {
                    routes
                        .entry(path.to_owned())
                        .or_default()
                        .entry(table.path.clone())
                        .and_modify(|previous| {
                            if *previous != table.vaulted {
                                *previous = None;
                            }
                        })
                        .or_insert(table.vaulted);
                }
            }
        }
    }
    for recipe in catalog.recipes() {
        result.recipes.push(CraftRecipe {
            id: recipe.parent.clone(),
            name: recipe.parent_name.clone(),
        });
        let parent = parent_evidence(catalog, parent_holdings, &parent_quantity, &recipe.parent);
        for component in &recipe.components {
            let paths = std::iter::once(component.path.clone()).chain(
                component
                    .path
                    .strip_suffix("Component")
                    .map(|stem| format!("{stem}Blueprint")),
            );
            for path in paths {
                let entry = result.items.entry(path).or_default();
                entry.parent = match (entry.parent, parent) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    (None, value)
                        if catalog
                            .part_parent(&component.path)
                            .is_some_and(|(r, _)| r.parent == recipe.parent) =>
                    {
                        value
                    }
                    _ => None,
                };
            }
        }
    }
    project_ordinary_parents(
        &mut result,
        slices,
        catalog,
        parent_holdings,
        &parent_quantity,
    );
    let (reserve, uncertain_prerequisites) =
        project_reserves(slices, catalog, holdings, selected, quantity);
    let selections_valid = selected
        .iter()
        .all(|id| result.recipes.iter().any(|recipe| &recipe.id == id));
    result.reserve_known = reserve.values().copied().flatten().map(u64::from).sum();
    result.reserve_complete = selections_valid
        && uncertain_prerequisites.is_empty()
        && reserve.values().all(Option::is_some);
    for (path, entry) in &mut result.items {
        let canonical = catalog
            .part_parent(path)
            .map(|(_, slot)| slot.path.as_str())
            .unwrap_or(path);
        entry.reserve = if !selections_valid || uncertain_prerequisites.contains(canonical) {
            None
        } else {
            reserve.get(canonical).copied().unwrap_or(Some(0))
        };
        entry.vault = routes
            .get(path)
            .or_else(|| routes.get(canonical))
            .and_then(|states| {
                if states.values().any(|state| *state == Some(false)) {
                    Some(false)
                } else if states.values().all(|state| *state == Some(true)) {
                    Some(true)
                } else {
                    None
                }
            });
    }
    result
}

fn quantities(holdings: Option<&runtime::collection::MasteryHelperHoldings>) -> HashMap<&str, u32> {
    let mut quantity = HashMap::<&str, u32>::new();
    if let Some(holdings) = holdings {
        for row in holdings.rows.iter() {
            let count = quantity.entry(row.catalog_path()).or_default();
            *count = count.saturating_add(row.quantity);
        }
    }
    quantity
}

fn parent_evidence(
    catalog: &warframe_acquisition::CatalogIndex,
    holdings: Option<&runtime::collection::MasteryHelperHoldings>,
    quantity: &HashMap<&str, u32>,
    parent: &str,
) -> Option<bool> {
    let holdings = holdings?;
    let facts = &holdings.facts;
    let meta = catalog.resolve(parent)?;
    let owned = quantity.get(parent).copied().unwrap_or(0) > 0;
    let mastered = meta
        .category()
        .and_then(|category| mastery_rank(category, facts.xp(parent), meta.max_rank()))
        .is_some_and(|rank| meta.masterable() && rank >= meta.max_rank());
    if owned || mastered {
        return Some(true);
    }
    let ownership_known =
        facts.checklist_absence_known(parent, meta.category(), meta.inventory_suit())
            || catalog
                .inventory_weapon_section(parent)
                .is_some_and(|section| facts.weapon_absence_known(section));
    let mastery_known = !meta.masterable() || facts.xp_complete();
    (ownership_known && mastery_known).then_some(false)
}

fn project_ordinary_parents(
    result: &mut Evidence,
    slices: &runtime::Slices,
    catalog: &warframe_acquisition::CatalogIndex,
    holdings: Option<&runtime::collection::MasteryHelperHoldings>,
    quantity: &HashMap<&str, u32>,
) {
    let mut owners = HashMap::<String, Option<(&str, Option<bool>)>>::new();
    for (path, _) in catalog.classified_items() {
        // Prime recipes use the existing selling index and reserve selector above.
        if catalog.recipe(path).is_some() {
            continue;
        }
        let Some(recipe) = catalog.helper_recipe(path) else {
            continue;
        };
        let parent = parent_evidence(catalog, holdings, quantity, path);
        let mut paths = vec![path.to_owned()];
        for component in &recipe.components {
            if component.kind == ComponentKind::Ingredient {
                continue;
            }
            paths.push(component.path.clone());
            if component.kind == ComponentKind::Part
                && let Some(crafts) = &slices.collection.craft_catalog
                && let [craft] = crafts.index.recipes(&component.path)
            {
                paths.push(craft.blueprint.clone());
            }
        }
        for component in paths {
            owners
                .entry(component)
                .and_modify(|previous| {
                    if previous.is_some_and(|(owner, _)| owner != path) {
                        *previous = None;
                    }
                })
                .or_insert(Some((path, parent)));
        }
    }
    for (path, owner) in owners {
        if catalog.part_parent(&path).is_none() {
            result.items.entry(path).or_default().parent = owner.and_then(|(_, value)| value);
        }
    }
}

fn project_reserves(
    slices: &runtime::Slices,
    catalog: &warframe_acquisition::CatalogIndex,
    holdings: Option<&runtime::collection::MasteryHelperHoldings>,
    selected: &HashSet<String>,
    quantity: &HashMap<&str, u32>,
) -> (HashMap<String, Option<u32>>, HashSet<String>) {
    let mut used = HashMap::<String, u32>::new();
    let mut reserve = HashMap::<String, Option<u32>>::new();
    let mut uncertain_prerequisites = HashSet::new();
    for recipe in catalog.recipes() {
        if !selected.contains(&recipe.parent) {
            continue;
        }
        let craft = slices
            .collection
            .craft_catalog
            .as_ref()
            .map(|read| read.index.recipes(&recipe.parent));
        let craft = craft
            .filter(|recipes| recipes.len() == 1)
            .map(|recipes| &recipes[0]);
        for slot in &recipe.components {
            let Some(craft) = craft else {
                reserve.insert(slot.path.clone(), None);
                continue;
            };
            if craft.has_secret_ingredients {
                reserve.insert(slot.path.clone(), None);
                continue;
            }
            let required = if slot.kind == ComponentKind::Blueprint {
                (craft.blueprint == slot.path && craft.consumes_blueprint).then_some(1)
            } else {
                craft
                    .ingredients
                    .iter()
                    .find(|ingredient| {
                        ingredient.path == slot.path
                            || slot
                                .path
                                .strip_suffix("Component")
                                .is_some_and(|stem| ingredient.path == format!("{stem}Blueprint"))
                    })
                    .map(|ingredient| ingredient.count)
            };
            let Some(required) = required else {
                reserve.insert(slot.path.clone(), None);
                continue;
            };
            let pending_parent = holdings
                .filter(|h| h.facts.pending_complete())
                .map(|h| h.facts.pending(&craft.blueprint) > 0);
            if pending_parent != Some(false) {
                let amount = pending_parent.map(|_| 0);
                reserve
                    .entry(slot.path.clone())
                    .and_modify(|old| *old = old.zip(amount).and_then(|(a, b)| a.checked_add(b)))
                    .or_insert(amount);
                continue;
            }
            if slot.kind == ComponentKind::Ingredient {
                let ingredient = craft.ingredients.iter().find(|i| i.path == slot.path);
                if let (Some(ingredient), Some(crafts)) =
                    (ingredient, slices.collection.craft_catalog.as_ref())
                {
                    allocate_prerequisite(
                        catalog,
                        &crafts.index,
                        holdings,
                        quantity,
                        &mut used,
                        &mut reserve,
                        &mut uncertain_prerequisites,
                        &mut HashSet::new(),
                        &slot.path,
                        required,
                        ingredient.category.as_deref(),
                    );
                } else {
                    mark_dependency_unknown(
                        catalog,
                        &slot.path,
                        &mut uncertain_prerequisites,
                        &mut HashSet::new(),
                    );
                }
                continue;
            }
            let reduction = part_reduction(slot, holdings, quantity, &mut used, required);
            let amount = reduction.map(|n| required.saturating_sub(n));
            reserve
                .entry(slot.path.clone())
                .and_modify(|old| *old = old.zip(amount).and_then(|(a, b)| a.checked_add(b)))
                .or_insert(amount);
        }
    }
    (reserve, uncertain_prerequisites)
}

fn part_reduction(
    slot: &warframe_acquisition::RecipeComponent,
    holdings: Option<&runtime::collection::MasteryHelperHoldings>,
    quantity: &HashMap<&str, u32>,
    used: &mut HashMap<String, u32>,
    required: u32,
) -> Option<u32> {
    if slot.kind == ComponentKind::Part {
        let built = slot
            .path
            .strip_suffix("Component")
            .map(|_| slot.path.clone());
        match (built, holdings) {
            (Some(built), Some(holdings))
                if holdings.facts.prime_parts_complete() && holdings.facts.pending_complete() =>
            {
                let already = used.entry(built.clone()).or_default();
                let available = quantity
                    .get(built.as_str())
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(
                        holdings
                            .facts
                            .pending(&slot.path.replace("Component", "Blueprint")),
                    )
                    .saturating_sub(*already);
                let consumed = available.min(required);
                *already = already.saturating_add(consumed);
                Some(consumed)
            }
            (None, _) => Some(0),
            _ => None,
        }
    } else {
        Some(0)
    }
}

fn mark_dependency_unknown(
    catalog: &warframe_acquisition::CatalogIndex,
    path: &str,
    unknown: &mut HashSet<String>,
    seen: &mut HashSet<String>,
) {
    if !seen.insert(path.to_owned()) {
        return;
    }
    if let Some(recipe) = catalog.recipe(path) {
        for slot in &recipe.components {
            unknown.insert(slot.path.clone());
            if slot.kind == ComponentKind::Ingredient {
                mark_dependency_unknown(catalog, &slot.path, unknown, seen);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Allocation shares inventory and uncertainty across recipe branches"
)]
fn allocate_prerequisite(
    catalog: &warframe_acquisition::CatalogIndex,
    crafts: &warframe_acquisition::CraftCatalog,
    holdings: Option<&runtime::collection::MasteryHelperHoldings>,
    quantities: &HashMap<&str, u32>,
    used: &mut HashMap<String, u32>,
    reserve: &mut HashMap<String, Option<u32>>,
    unknown: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
    path: &str,
    required: u32,
    category: Option<&str>,
) {
    let recipes = crafts.recipes(path);
    if !visiting.insert(path.to_owned()) || recipes.len() != 1 {
        mark_dependency_unknown(catalog, path, unknown, &mut HashSet::new());
        return;
    }
    let recipe = &recipes[0];
    let available = holdings.and_then(|h| {
        let facts = &h.facts;
        let (built, built_known) =
            category.and_then(|section| facts.foundry_count(section, path))?;
        let (pending, pending_known) = facts.foundry_count("PendingRecipes", &recipe.blueprint)?;
        if !built_known || !pending_known || built != quantities.get(path).copied().unwrap_or(0) {
            return None;
        }
        built.checked_add(pending.checked_mul(recipe.output)?)
    });
    let Some(available) = available else {
        mark_dependency_unknown(catalog, path, unknown, &mut HashSet::new());
        visiting.remove(path);
        return;
    };
    let used_count = used.entry(path.to_owned()).or_default();
    let consumed = available.saturating_sub(*used_count).min(required);
    *used_count = used_count.saturating_add(consumed);
    let builds = required.saturating_sub(consumed).div_ceil(recipe.output);
    if builds == 0 {
        visiting.remove(path);
        return;
    }
    if recipe.has_secret_ingredients {
        mark_dependency_unknown(catalog, path, unknown, &mut HashSet::new());
    }
    if recipe.consumes_blueprint
        && let Some((_, slot)) = catalog.part_parent(&recipe.blueprint)
    {
        add_reserve(reserve, &slot.path, Some(builds));
    }
    for input in &recipe.ingredients {
        let Some(count) = input.count.checked_mul(builds) else {
            mark_dependency_unknown(catalog, path, unknown, &mut HashSet::new());
            continue;
        };
        if let Some((_, slot)) = catalog.part_parent(&input.path) {
            if slot.path.ends_with("Component") {
                // A built component may satisfy the requirement before its blueprint is reserved.
                let subrecipes = crafts.recipes(&input.path);
                let available = holdings.and_then(|h| {
                    let (built, known) = input
                        .category
                        .as_deref()
                        .and_then(|section| h.facts.foundry_count(section, &input.path))?;
                    if !known || subrecipes.len() != 1 {
                        return None;
                    }
                    let (pending, pending_known) = h
                        .facts
                        .foundry_count("PendingRecipes", &subrecipes[0].blueprint)?;
                    if !pending_known {
                        return None;
                    }
                    built.checked_add(pending.checked_mul(subrecipes[0].output)?)
                });
                let amount = available.map(|available| {
                    let consumed = used.entry(input.path.clone()).or_default();
                    let take = available.saturating_sub(*consumed).min(count);
                    *consumed = consumed.saturating_add(take);
                    count - take
                });
                add_reserve(reserve, &slot.path, amount);
            } else {
                add_reserve(reserve, &slot.path, Some(count));
            }
        } else if catalog.recipe(&input.path).is_some() {
            allocate_prerequisite(
                catalog,
                crafts,
                holdings,
                quantities,
                used,
                reserve,
                unknown,
                visiting,
                &input.path,
                count,
                input.category.as_deref(),
            );
        }
    }
    visiting.remove(path);
}

fn add_reserve(reserve: &mut HashMap<String, Option<u32>>, path: &str, amount: Option<u32>) {
    reserve
        .entry(path.to_owned())
        .and_modify(|old| *old = old.zip(amount).and_then(|(a, b)| a.checked_add(b)))
        .or_insert(amount);
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::collection::{CollectionRow, MasteryHelperHoldings, RelicCatalogRead};
    use std::sync::Arc;
    use warframe_acquisition::{CatalogIndex, CatalogLoadSource, MasteryFacts, RelicRewardIndex};

    const PARENT: &str = "/Lotus/Weapons/Tenno/Pistol/TestPrime";
    const PART: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/TestPrimeBarrel";
    fn fixture() -> runtime::Slices {
        let catalog = CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/TestPrime","name":"Test Prime","category":"Secondary","type":"Pistol","masterable":true,"components":[
                {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestPrimeBarrel","name":"Barrel","itemCount":2,"tradable":true,"ducats":15}
            ]}
        ]"#).unwrap();
        let mut slices = runtime::Slices::default();
        Arc::make_mut(&mut slices.collection).overlay_data.catalog = Some(Arc::new(catalog));
        slices
    }
    fn relics(slices: &mut runtime::Slices, json: &[u8]) {
        Arc::make_mut(&mut slices.collection).relic_catalog = Some(RelicCatalogRead {
            index: Arc::new(RelicRewardIndex::from_wfcd_json(json).unwrap()),
            source: CatalogLoadSource::Network,
            fetched_unix: 1,
            snapshot_date: None,
            requires_refresh: false,
        });
    }
    #[test]
    fn no_selection_is_known_zero_and_partial_parent_stays_unknown() {
        let mut slices = fixture();
        let evidence = project(&slices, &HashSet::new());
        assert_eq!(evidence.items[PART].reserve, Some(0));
        assert_eq!(evidence.items[PART].parent, None);
        Arc::make_mut(&mut slices.collection).mastery_helper_holdings =
            Some(MasteryHelperHoldings {
                rows: Arc::from([CollectionRow {
                    id: PARENT.into(),
                    quantity: 1,
                    ..Default::default()
                }]),
                facts: Arc::new(MasteryFacts::default()),
            });
        assert_eq!(
            project(&slices, &HashSet::new()).items[PART].parent,
            Some(true)
        );
    }
    #[test]
    fn ordinary_parent_ownership_covers_part_and_recipe_blueprint() {
        use runtime::collection::CraftCatalogRead;
        use warframe_acquisition::CraftCatalog;

        let parent = "/Lotus/Weapons/Test/Rifle";
        let part = "/Lotus/Types/Recipes/Weapons/WeaponParts/TestRifleBarrel";
        let blueprint = "/Lotus/Types/Recipes/Weapons/WeaponParts/TestBarrelBlueprint";
        let catalog = CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Test/Rifle","name":"Test Rifle","category":"Primary","type":"Rifle","masterable":true,"components":[
                {"uniqueName":"/Lotus/Types/Recipes/Weapons/TestRifleBlueprint","name":"Blueprint"},
                {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestRifleBarrel","name":"Barrel","tradable":false}
            ]},
            {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/TestPrime","name":"Test Prime","category":"Secondary","type":"Pistol","masterable":true,"components":[
                {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}
            ]}
        ]"#).unwrap();
        let crafts = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestBarrelBlueprint","resultType":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestRifleBarrel","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let mut slices = runtime::Slices::default();
        let collection = Arc::make_mut(&mut slices.collection);
        collection.overlay_data.catalog = Some(Arc::new(catalog));
        collection.craft_catalog = Some(CraftCatalogRead {
            index: Arc::new(crafts),
            fetched_unix: 1,
            modified_unix: None,
            manifest: String::new(),
        });
        let unknown = project(&slices, &HashSet::new());
        for path in [parent, part, blueprint] {
            assert_eq!(unknown.items[path].parent, None);
        }
        Arc::make_mut(&mut slices.collection).saved_mastery_helper_holdings =
            Some(MasteryHelperHoldings {
                rows: Arc::from([CollectionRow {
                    id: format!("{parent}#0"),
                    quantity: 1,
                    rank: Some(0),
                    ..Default::default()
                }]),
                facts: Arc::new(MasteryFacts::default()),
            });
        Arc::make_mut(&mut slices.selling).inventory_saved_at = Some(1);
        let owned = project(&slices, &HashSet::new());
        for path in [parent, part, blueprint] {
            assert_eq!(owned.items[path].parent, Some(true));
            assert_eq!(owned.items[path].reserve, Some(0));
        }
        assert!(owned.recipes.iter().any(|recipe| recipe.id == PARENT));
        let unrelated = project(&slices, &[PARENT.to_owned()].into_iter().collect());
        assert_eq!(unrelated.items[blueprint].reserve, Some(0));
        assert_eq!(unrelated.items[PART].reserve, None);
        let unknown_selection = project(&slices, &["unknown".to_owned()].into_iter().collect());
        assert_eq!(unknown_selection.items[blueprint].reserve, None);

        // The owned filter sees saved parent evidence, but saved stock is never
        // eligible for the safe-to-list filter or market writes.
        use crate::selling::inventory::{Filters, Inputs, QuoteCache, build};
        use runtime::selling::{SellingRow, SetEvidence};
        let selling = Arc::make_mut(&mut slices.selling);
        selling.rows = Arc::from([
            SellingRow {
                item: CollectionRow {
                    id: format!("{parent}#set:blueprint"),
                    quantity: 1,
                    ..Default::default()
                },
                set: SetEvidence::Complete(1),
                listing_subtype: Some("blueprint".into()),
                ..Default::default()
            },
            SellingRow {
                item: CollectionRow {
                    id: blueprint.into(),
                    quantity: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
        ]);
        let favorites = HashSet::new();
        let quotes = QuoteCache::default();
        let inputs = || Inputs {
            slice: &slices.selling,
            market: &slices.market,
            evidence: &owned,
            favorites: &favorites,
            holdings: None,
            quotes: &quotes,
            now: 0,
        };
        let owned_filter = Filters {
            parent: 1,
            ..Default::default()
        };
        for category in [0, 6] {
            let filters = Filters {
                category,
                ..owned_filter
            };
            assert_eq!(build(inputs(), filters).0.len(), 1);
            let safe_filter = Filters {
                stock: 1,
                ..filters
            };
            assert!(build(inputs(), safe_filter).0.is_empty());
        }

        let live_owned = slices.collection.saved_mastery_helper_holdings.clone();
        Arc::make_mut(&mut slices.collection).mastery_helper_holdings = live_owned;
        assert_eq!(
            project(&slices, &HashSet::new()).items[blueprint].parent,
            Some(true)
        );

        // A newer live snapshot overrides a stale saved positive, even if its
        // absence is unknown. The saved row must not leak into live evidence.
        Arc::make_mut(&mut slices.collection).mastery_helper_holdings =
            Some(MasteryHelperHoldings {
                rows: Arc::from([]),
                facts: Arc::new(MasteryFacts::default()),
            });
        for path in [parent, part, blueprint] {
            assert_eq!(project(&slices, &HashSet::new()).items[path].parent, None);
        }
    }

    #[test]
    fn shared_whole_prerequisite_is_consumed_once() {
        use warframe_acquisition::{CraftCatalog, InventoryJsonDecoder};
        let slices = fixture();
        let catalog = slices.collection.overlay_data.catalog.as_ref().unwrap();
        let crafts = CraftCatalog::from_export(br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/TestBlueprint","resultType":"/Lotus/Weapons/Tenno/Pistol/TestPrime","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestPrimeBarrel","ItemCount":2,"ProductCategory":"MiscItems"}]}]}"#).unwrap();
        let (snapshot, facts) = InventoryJsonDecoder::default().decode_with_facts(br#"{"LastInventorySync":1,"MiscItems":[{"ItemType":"/Lotus/Weapons/Tenno/Pistol/TestPrime","ItemCount":1}],"Recipes":[],"PendingRecipes":[]}"#).unwrap();
        let holdings = MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let quantities = [(PARENT, 1)].into_iter().collect();
        let mut used = HashMap::new();
        let mut reserve = HashMap::new();
        let mut unknown = HashSet::new();
        for _ in 0..2 {
            allocate_prerequisite(
                catalog,
                &crafts,
                Some(&holdings),
                &quantities,
                &mut used,
                &mut reserve,
                &mut unknown,
                &mut HashSet::new(),
                PARENT,
                1,
                Some("MiscItems"),
            );
        }
        assert!(unknown.is_empty());
        assert_eq!(reserve.get(PART), Some(&Some(2)));
        let (snapshot, facts) = InventoryJsonDecoder::default().decode_with_facts(br#"{"LastInventorySync":1,"MiscItems":[],"Recipes":[{"ItemType":"/Lotus/Recipes/TestBlueprint","ItemCount":1}],"PendingRecipes":[{"ItemType":"/Lotus/Recipes/TestBlueprint","ItemCount":1}]}"#).unwrap();
        let pending = MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let quantities = HashMap::new();
        let mut used = HashMap::new();
        let mut reserve = HashMap::new();
        let mut unknown = HashSet::new();
        for _ in 0..2 {
            allocate_prerequisite(
                catalog,
                &crafts,
                Some(&pending),
                &quantities,
                &mut used,
                &mut reserve,
                &mut unknown,
                &mut HashSet::new(),
                PARENT,
                1,
                Some("MiscItems"),
            );
        }
        assert!(unknown.is_empty());
        assert_eq!(reserve.get(PART), Some(&Some(2)));
    }
    #[test]
    fn ambiguous_reward_name_does_not_assign_a_vault_state() {
        let mut slices = fixture();
        let catalog = CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/TestPrime","name":"Test Prime","category":"Secondary","type":"Pistol","masterable":true,"components":[{"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/TestPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}]},
            {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/OtherPrime","name":"Test Prime","category":"Secondary","type":"Pistol","masterable":true,"components":[{"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/OtherPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}]}
        ]"#).unwrap();
        Arc::make_mut(&mut slices.collection).overlay_data.catalog = Some(Arc::new(catalog));
        relics(&mut slices, br#"[{"uniqueName":"/Lotus/Types/Game/Projections/A","name":"A","vaulted":true,"rewards":[{"item":{"name":"Test Prime Barrel"}}]}]"#);
        assert_eq!(project(&slices, &HashSet::new()).items[PART].vault, None);
    }
    #[test]
    fn active_route_beats_vaulted_route_but_partial_routes_are_unknown() {
        let mut slices = fixture();
        relics(&mut slices, br#"[
            {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"A","vaulted":true,"rewards":[{"item":{"name":"Test Prime Barrel"}}]},
            {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"B","vaulted":false,"rewards":[{"item":{"name":"Test Prime Barrel"}}]}
        ]"#);
        assert_eq!(
            project(&slices, &HashSet::new()).items[PART].vault,
            Some(false)
        );
        relics(&mut slices, br#"[
            {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"A","vaulted":false,"rewards":[{"item":{"name":"Test Prime Barrel"}}]},
            {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"B","rewards":[{"item":{"name":"Test Prime Barrel"}}]}
        ]"#);
        assert_eq!(
            project(&slices, &HashSet::new()).items[PART].vault,
            Some(false)
        );
        relics(&mut slices, br#"[
            {"uniqueName":"/Lotus/Types/Game/Projections/A","name":"A","vaulted":true,"rewards":[{"item":{"name":"Test Prime Barrel"}}]},
            {"uniqueName":"/Lotus/Types/Game/Projections/B","name":"B","rewards":[{"item":{"name":"Test Prime Barrel"}}]}
        ]"#);
        assert_eq!(project(&slices, &HashSet::new()).items[PART].vault, None);
    }
}
