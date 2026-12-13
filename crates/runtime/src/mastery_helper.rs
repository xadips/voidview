//! Mastery-helper projection. All inventory claims require a live, unpaged read.
use std::collections::{BTreeMap, BTreeSet};

use warframe_acquisition::{
    CatalogIndex, ComponentKind, CraftCatalog, PriceTable, RecipeComponent, mastery_rank,
};

use crate::collection::{Category, MasteryHelperHoldings};
use crate::slices::MasterySlice;

pub mod relics;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    ToLevel,
    OwnedUnknown,
    InFoundry,
    Missing,
    Unknown,
}

/// A tracked recipe input. `missing` is None when the inventory cannot establish a shortfall;
/// pending builds are shown separately from held inputs and cannot establish crafting readiness.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingComponent {
    pub path: String,
    pub name: String,
    pub kind: ComponentKind,
    pub required: u32,
    /// Held count or a lower bound, or None when pending builds cannot be separated from it.
    pub held: Option<u32>,
    pub held_complete: bool,
    pub in_foundry: u32,
    pub foundry_complete: bool,
    pub missing: Option<u32>,
    pub unit_price: Option<u32>,
    pub tradable: bool,
    pub trade_unknown: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Estimate {
    /// All tracked marketable inputs have known deficits and prices.
    Complete(u64),
    /// Only the known, priced missing marketable inputs are included.
    Partial(u64),
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub path: String,
    pub name: String,
    pub category: Category,
    /// Helper display grouping; independent of mastery and inventory categories.
    pub vehicle: bool,
    pub state: State,
    pub rank: Option<u32>,
    /// A rank from a partial XP section is a lower bound, not a complete history.
    pub rank_complete: bool,
    pub max_rank: u32,
    /// Best observed cap for an owned rank-40 item, with completeness of the copy evidence.
    pub rank_cap: Option<(u32, bool)>,
    /// Remaining mastery at the observed historical rank; an upper bound when history is partial.
    pub remaining: Option<u32>,
    pub in_foundry: u32,
    pub foundry_complete: bool,
    /// For missing or ownership-unknown gear only. None also covers untracked recipes;
    /// Some is always partial recipe coverage and unknown ownership is not actionable.
    pub components: Option<Vec<MissingComponent>>,
    pub estimate: Estimate,
}

/// Query the mastery checklist against independent live holdings and public prices.
/// A recipe is a projection of marketable parts and whole-item inputs, not a full foundry recipe.
pub fn query(
    mastery: &MasterySlice,
    catalog: &CatalogIndex,
    prices: Option<&PriceTable>,
    live: Option<&MasteryHelperHoldings>,
    crafting: Option<&CraftCatalog>,
) -> Vec<Row> {
    let Some(live) = live.filter(|_| mastery.available) else {
        return Vec::new();
    };
    let mut counts = BTreeMap::<&str, u32>::new();
    for row in live.rows.iter() {
        let held = counts.entry(row.catalog_path()).or_default();
        *held = held.saturating_add(row.quantity);
    }
    let quantity = |path: &str| counts.get(path).copied().unwrap_or(0);
    let facts = &live.facts;
    let mut result = BTreeMap::new();
    for item in mastery.items.iter() {
        let path = item.catalog_path();
        let Some(meta) = catalog.resolve(path) else {
            continue;
        };
        let Some(category) = meta.category() else {
            continue;
        };
        let modular = modular_count(facts, path);
        let item_quantity = modular.map_or_else(
            || quantity(path),
            |count| count.map_or(0, |(count, _)| count),
        );
        let xp = facts.xp(path);
        let rank = (facts.xp_complete() || xp > 0)
            .then(|| mastery_rank(category, xp, meta.max_rank()))
            .flatten();
        if rank == Some(meta.max_rank()) {
            continue;
        }
        let recipe = catalog.helper_recipe(path);
        let blueprint = recipe.and_then(|r| {
            r.components
                .iter()
                .find(|c| c.kind == ComponentKind::Blueprint)
        });
        let recipes = crafting.map_or(&[][..], |catalog| catalog.recipes(path));
        let mut blueprint_paths = recipes
            .iter()
            .map(|recipe| recipe.blueprint.as_str())
            .collect::<BTreeSet<_>>();
        if let Some(blueprint) = blueprint {
            blueprint_paths.insert(&blueprint.path);
        }
        let pending = blueprint_paths.into_iter().fold(0_u32, |total, path| {
            total.saturating_add(facts.pending(path))
        });
        let foundry_complete = facts.pending_complete() && !recipes.is_empty();
        let state = if item_quantity > 0 && facts.xp_complete() {
            State::ToLevel
        } else if item_quantity > 0 {
            State::OwnedUnknown
        } else if pending > 0 {
            State::InFoundry
        } else if modular.is_some_and(|count| count.is_some_and(|(_, complete)| complete))
            || (modular.is_none()
                && facts.checklist_absence_known(path, Some(category), meta.inventory_suit()))
            || (modular.is_none()
                && catalog
                    .inventory_weapon_section(path)
                    .is_some_and(|section| facts.weapon_absence_known(section)))
        {
            State::Missing
        } else {
            State::Unknown
        };
        let components = recipe
            .filter(|_| matches!(state, State::Missing | State::Unknown))
            .map(|recipe| {
                recipe
                    .components
                    .iter()
                    .map(|slot| {
                        component(
                            slot,
                            catalog,
                            prices,
                            &quantity,
                            facts,
                            crafting,
                            catalog.recipe(path).is_none() && category == Category::Weapon,
                        )
                    })
                    .collect::<Vec<_>>()
            });
        let estimate = components
            .as_deref()
            .map_or(Estimate::Unavailable, estimate_parts);
        result.entry(path.to_owned()).or_insert(Row {
            path: path.to_owned(),
            name: meta.name().to_owned(),
            category,
            vehicle: category == Category::Vehicle || meta.mastery_vehicle(),
            state,
            rank,
            rank_complete: facts.xp_complete(),
            max_rank: meta.max_rank(),
            rank_cap: (meta.max_rank() == 40 && item_quantity > 0)
                .then(|| facts.rank_cap(path))
                .flatten(),
            remaining: rank.map(|rank| {
                let per_rank = match category {
                    Category::Weapon => 100,
                    Category::Frame | Category::Companion | Category::Vehicle => 200,
                    _ => 0,
                };
                (meta.max_rank() - rank) * per_rank
            }),
            in_foundry: pending,
            foundry_complete,
            components,
            estimate,
        });
    }
    let mut rows = result.into_values().collect::<Vec<_>>();
    sort_rows(&mut rows);
    rows
}

fn sort_rows(rows: &mut [Row]) {
    rows.sort_by(|a, b| {
        let sort = |r: &Row| match r.estimate {
            Estimate::Complete(value) => (0, value),
            Estimate::Partial(value) => (1, value),
            Estimate::Unavailable => (2, 0),
        };
        (sort(a), &a.name, &a.path).cmp(&(sort(b), &b.name, &b.path))
    });
}

fn modular_count(
    facts: &warframe_acquisition::MasteryFacts,
    path: &str,
) -> Option<Option<(u32, bool)>> {
    (warframe_acquisition::canonical_zaw_strike(path).is_some()
        || warframe_acquisition::is_kitgun_chamber(path)
        || warframe_acquisition::is_amp_prism(path))
    .then(|| facts.modular_weapon_count(path))
}

fn estimate_parts(components: &[MissingComponent]) -> Estimate {
    if !components.iter().any(|slot| slot.tradable) {
        return Estimate::Unavailable;
    }
    let mut total = 0_u64;
    let mut partial = components
        .iter()
        .any(|slot| slot.trade_unknown && slot.missing != Some(0));
    let mut priced = false;
    for slot in components.iter().filter(|slot| slot.tradable) {
        match (slot.missing, slot.unit_price) {
            (Some(0), _) => {}
            (Some(n), Some(price)) => {
                total = total.saturating_add(u64::from(n) * u64::from(price));
                priced = true;
            }
            _ => partial = true,
        }
    }
    if !partial {
        Estimate::Complete(total)
    } else if priced {
        Estimate::Partial(total)
    } else {
        Estimate::Unavailable
    }
}

fn component(
    slot: &RecipeComponent,
    catalog: &CatalogIndex,
    prices: Option<&PriceTable>,
    quantity: &impl Fn(&str) -> u32,
    facts: &warframe_acquisition::MasteryFacts,
    crafting: Option<&CraftCatalog>,
    ordinary_weapon_recipe: bool,
) -> MissingComponent {
    let parent = catalog.part_parent(&slot.path).map(|(parent, _)| parent);
    let synthetic = parent.is_some_and(|parent| catalog.recipe_is_synthetic(&parent.parent));
    let alias = parent
        .and_then(|parent| catalog.recipe_component_alias(&parent.parent, &slot.path))
        .map(str::to_owned)
        .or_else(|| {
            (slot.kind == ComponentKind::Part)
                .then(|| {
                    slot.path
                        .strip_suffix("Component")
                        .map(|stem| format!("{stem}Blueprint"))
                })
                .flatten()
        });
    let observed_held = quantity(&slot.path).saturating_add(alias.as_deref().map_or(0, quantity));
    // Recipe stacks include pending builds; subtracting only a partial PendingRecipes section
    // cannot prove how many copies are held. These stacks have no independent source provenance.
    let held = (slot.kind == ComponentKind::Ingredient || facts.pending_complete())
        .then_some(observed_held);
    let ingredient_blueprint = (slot.kind == ComponentKind::Ingredient)
        .then(|| catalog.helper_recipe(&slot.path))
        .flatten()
        .and_then(|recipe| {
            recipe
                .components
                .iter()
                .find(|c| c.kind == ComponentKind::Blueprint)
        });
    let (pending, foundry_complete) = component_pending(
        slot,
        alias.as_deref(),
        ingredient_blueprint,
        crafting,
        facts,
    );
    let observed = observed_held.saturating_add(pending);
    let complete = match slot.kind {
        ComponentKind::Blueprint | ComponentKind::Part => {
            slot.tradable
                && (catalog.resolve(&slot.path).is_some_and(|meta| {
                    meta.category() == Some(warframe_domain::Category::PrimePart)
                        && facts.prime_parts_complete()
                }) || (alias.is_none()
                    && catalog
                        .inventory_weapon_part_section(&slot.path)
                        .is_some_and(|section| facts.weapon_part_absence_known(section))))
        }
        ComponentKind::Ingredient => catalog.resolve(&slot.path).is_some_and(|meta| {
            facts.checklist_absence_known(&slot.path, meta.category(), meta.inventory_suit())
                || catalog
                    .inventory_weapon_section(&slot.path)
                    .is_some_and(|section| facts.weapon_absence_known(section))
        }),
    };
    let missing = (observed >= slot.per_build || (complete && foundry_complete))
        .then(|| slot.per_build.saturating_sub(observed));
    let name_path = alias.as_deref().unwrap_or(&slot.path);
    let metadata = catalog
        .resolve(name_path)
        .or_else(|| catalog.resolve(&slot.path));
    let market_name = (ordinary_weapon_recipe
        && matches!(slot.kind, ComponentKind::Blueprint | ComponentKind::Part))
    .then(|| catalog.helper_component_market_name(&slot.path))
    .flatten();
    let name = market_name.map_or_else(
        || metadata.map_or_else(|| slot.name.clone(), |meta| meta.name().to_owned()),
        str::to_owned,
    );
    // Generic slot labels such as "Blueprint" are not an unambiguous market identity.
    let unit_price = if synthetic {
        metadata.and_then(|meta| prices.and_then(|prices| prices.mastery_price_for(meta.name())))
    } else if !slot.tradable {
        None
    } else if ordinary_weapon_recipe
        && matches!(slot.kind, ComponentKind::Blueprint | ComponentKind::Part)
    {
        market_name.and_then(|name| prices.and_then(|prices| prices.mastery_price_for(name)))
    } else {
        metadata.and_then(|meta| prices.and_then(|prices| prices.mastery_price_for(meta.name())))
    }
    .filter(|price| *price > 0);
    MissingComponent {
        path: slot.path.clone(),
        name,
        kind: slot.kind,
        required: slot.per_build,
        held,
        held_complete: complete,
        in_foundry: pending,
        foundry_complete,
        missing,
        unit_price,
        tradable: slot.tradable || (synthetic && unit_price.is_some()),
        trade_unknown: synthetic && unit_price.is_none(),
    }
}

fn component_pending(
    slot: &RecipeComponent,
    alias: Option<&str>,
    ingredient_blueprint: Option<&RecipeComponent>,
    crafting: Option<&CraftCatalog>,
    facts: &warframe_acquisition::MasteryFacts,
) -> (u32, bool) {
    let mut blueprints = BTreeMap::<&str, u32>::new();
    let fallback = match slot.kind {
        ComponentKind::Part => alias.or_else(|| {
            slot.path
                .ends_with("Blueprint")
                .then_some(slot.path.as_str())
        }),
        ComponentKind::Blueprint => Some(slot.path.as_str()),
        ComponentKind::Ingredient => ingredient_blueprint.map(|blueprint| blueprint.path.as_str()),
    };
    if let Some(path) = fallback {
        blueprints.insert(path, 1);
    }
    let mut mapped = false;
    if let Some(crafting) = crafting {
        for result in std::iter::once(slot.path.as_str()).chain(alias) {
            for recipe in crafting.recipes(result) {
                mapped = true;
                blueprints.insert(recipe.blueprint.as_str(), recipe.output);
            }
        }
    }
    let pending = blueprints
        .into_iter()
        .fold(0_u32, |total, (blueprint, output)| {
            total.saturating_add(facts.pending(blueprint).saturating_mul(output))
        });
    let complete = facts.pending_complete()
        && match slot.kind {
            ComponentKind::Blueprint => true,
            ComponentKind::Part => crafting.is_some(),
            ComponentKind::Ingredient => mapped,
        };
    (pending, complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CollectionRow;
    use std::sync::Arc;
    use warframe_acquisition::InventoryJsonDecoder;

    const FRAME: &str = "/Lotus/Powersuits/Test/TestPrime";
    const FRAME_BP: &str = "/Lotus/Types/Recipes/TestPrimeBlueprint";
    const PART: &str = "/Lotus/Types/Recipes/TestPrimeChassisComponent";
    const ALIAS: &str = "/Lotus/Types/Recipes/TestPrimeChassisBlueprint";
    const SYSTEMS: &str = "/Lotus/Types/Recipes/TestPrimeSystemsComponent";
    const GUN: &str = "/Lotus/Weapons/TestGunPrime";
    const GUN_BP: &str = "/Lotus/Types/Recipes/TestGunPrimeBlueprint";
    const BLADE: &str = "/Lotus/Types/Recipes/TestGunPrimeBlade";
    const SWORD: &str = "/Lotus/Weapons/Paracesis";
    const PAIR: &str = "/Lotus/Weapons/TestPairPrime";
    const PAIR_BP: &str = "/Lotus/Types/Recipes/TestPairPrimeBlueprint";

    fn catalog() -> CatalogIndex {
        let data = serde_json::json!([
          {"uniqueName":FRAME,"name":"Test Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
            {"uniqueName":FRAME_BP,"name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":PART,"name":"Chassis","tradable":true,"ducats":15},
            {"uniqueName":SYSTEMS,"name":"Systems","tradable":true,"ducats":15}]},
          {"uniqueName":GUN,"name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
            {"uniqueName":GUN_BP,"name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":BLADE,"name":"Blade","itemCount":2,"tradable":true,"ducats":15}]},
          {"uniqueName":PAIR,"name":"Test Pair Prime","type":"Pistol","category":"Secondary","masterable":true,"components":[
            {"uniqueName":PAIR_BP,"name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":GUN,"name":"Test Gun Prime","itemCount":2,"tradable":false}]},
          {"uniqueName":SWORD,"name":"Paracesis","type":"Melee","category":"Melee","masterable":true}
        ]);
        CatalogIndex::from_wfcd_json(data.to_string().as_bytes()).unwrap()
    }

    fn recipes() -> CraftCatalog {
        let recipes = [(FRAME, FRAME_BP), (GUN, GUN_BP), (PAIR, PAIR_BP)]
            .into_iter()
            .map(|(result, blueprint)| {
                serde_json::json!({
                    "uniqueName": blueprint, "resultType": result, "num": 1,
                    "consumeOnUse": true, "buildPrice": 100, "buildTime": 60, "ingredients": []
                })
            })
            .collect::<Vec<_>>();
        CraftCatalog::from_export(
            serde_json::json!({"ExportRecipes": recipes})
                .to_string()
                .as_bytes(),
        )
        .unwrap()
    }

    fn fixture(catalog: &CatalogIndex, partial: bool) -> (MasterySlice, MasteryHelperHoldings) {
        let mut payload = serde_json::json!({
            "LastInventorySync":1, "Suits":[],
            "LongGuns":[{"ItemType":SWORD}],
            "MiscItems":[{"ItemType":BLADE,"ItemCount":1}],
            "Recipes":[{"ItemType":ALIAS,"ItemCount":2}, {"ItemType":GUN_BP,"ItemCount":1}],
            "PendingRecipes":[{"ItemType":ALIAS,"ItemCount":1}],
            "XPInfo":[{"ItemType":SWORD,"XP":612500}]
        });
        if partial {
            payload["XPInfo"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"ItemType":null}));
            payload.as_object_mut().unwrap().remove("MiscItems");
        }
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let rows: Arc<[CollectionRow]> =
            snapshot.entries().iter().map(CollectionRow::from).collect();
        let mastery = MasterySlice {
            available: true,
            items: [FRAME, GUN, PAIR, SWORD]
                .iter()
                .map(|path| CollectionRow {
                    id: (*path).to_owned(),
                    ..CollectionRow::default()
                })
                .collect(),
            ..MasterySlice::default()
        };
        (
            mastery,
            MasteryHelperHoldings {
                rows,
                facts: Arc::new(facts),
            },
        )
    }

    #[test]
    fn counts_aliases_repeated_inputs_pending_and_rank_forty() {
        let catalog = catalog();
        let (mastery, live) = fixture(&catalog, false);
        let prices = PriceTable::from_dump_json(
            br#"{
            "Test Prime Blueprint":[{"order_type":"sell","median":8,"volume":4}],
            "Test Prime Systems Blueprint":[{"order_type":"sell","median":2,"volume":4}],
            "Test Gun Prime Blade":[{"order_type":"sell","median":4,"volume":4}],
            "Test Pair Prime Blueprint":[{"order_type":"sell","median":12,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap();
        let recipes = recipes();
        let rows = query(
            &mastery,
            &catalog,
            Some(&prices),
            Some(&live),
            Some(&recipes),
        );
        let frame = rows.iter().find(|row| row.path == FRAME).unwrap();
        assert_eq!(frame.state, State::Missing);
        let component = frame
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == PART)
            .unwrap();
        assert_eq!(
            (component.held, component.in_foundry, component.missing),
            (Some(1), 1, Some(0))
        );
        assert_eq!(frame.estimate, Estimate::Complete(10));
        let gun = rows.iter().find(|row| row.path == GUN).unwrap();
        assert_eq!(gun.state, State::Missing);
        let blade = gun
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == BLADE)
            .unwrap();
        assert_eq!(
            (blade.required, blade.held, blade.missing),
            (2, Some(1), Some(1))
        );
        assert_eq!(gun.estimate, Estimate::Complete(4));
        let pair = rows.iter().find(|row| row.path == PAIR).unwrap();
        let ingredient = pair
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == GUN)
            .unwrap();
        assert_eq!(
            (
                ingredient.required,
                ingredient.held,
                ingredient.in_foundry,
                ingredient.missing
            ),
            (2, Some(0), 0, Some(2))
        );
        let sword = rows.iter().find(|row| row.path == SWORD).unwrap();
        assert_eq!(
            (sword.state, sword.rank, sword.max_rank),
            (State::ToLevel, Some(35), 40)
        );
        assert_eq!(rows[0].path, GUN, "complete tracked estimates sort by cost");
    }

    #[test]
    fn ordinary_excalibur_blueprint_is_matched_without_changing_prime_indexes() {
        const EXCALIBUR: &str = "/Lotus/Powersuits/Excalibur/Excalibur";
        const BP: &str = "/Lotus/Types/Recipes/WarframeRecipes/ExcaliburBlueprint";
        const CHASSIS: &str = "/Lotus/Types/Recipes/WarframeRecipes/ExcaliburChassisComponent";
        let json = serde_json::json!([{"uniqueName":EXCALIBUR,"name":"Excalibur",
            "type":"Warframe","category":"Warframes","masterable":true,"components":[
            {"uniqueName":BP,"name":"Blueprint","itemCount":1},
            {"uniqueName":CHASSIS,"name":"Chassis","itemCount":1},
            {"uniqueName":"/Lotus/Types/Items/MiscItems/OrokinCell","name":"Orokin Cell","itemCount":1}]}]);
        let catalog = CatalogIndex::from_wfcd_json(json.to_string().as_bytes()).unwrap();
        assert!(catalog.recipe(EXCALIBUR).is_none());
        assert!(catalog.part_parent(CHASSIS).is_none());
        assert!(catalog.helper_recipe(EXCALIBUR).is_some());
        let payload = serde_json::json!({"LastInventorySync":1, "Suits":[],
            "MiscItems":[], "Recipes":[{"ItemType":BP,"ItemCount":1}],
            "PendingRecipes":[{"ItemType":BP,"ItemCount":1}], "XPInfo":[],
            "LongGuns":[{"ItemType":"/Lotus/Weapons/Fixture"}]});
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let live = MasteryHelperHoldings {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Arc::new(facts),
        };
        let mastery = MasterySlice {
            available: true,
            items: vec![CollectionRow {
                id: EXCALIBUR.into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let rows = query(&mastery, &catalog, None, Some(&live), None);
        assert_eq!(rows[0].state, State::InFoundry);
        assert!(!rows[0].foundry_complete);
        assert!(rows[0].components.is_none());
    }

    #[test]
    fn a_parent_in_foundry_does_not_offer_its_inputs_as_missing() {
        let catalog = catalog();
        let (mastery, mut live) = fixture(&catalog, false);
        live.facts = Arc::new(warframe_acquisition::MasteryFacts::from_parts(
            BTreeMap::new(),
            [(GUN_BP.to_owned(), 1)].into_iter().collect(),
        ));
        let rows = query(&mastery, &catalog, None, Some(&live), None);
        let gun = rows.iter().find(|row| row.path == GUN).unwrap();
        assert_eq!(gun.state, State::InFoundry);
        assert!(gun.components.is_none());
        assert_eq!(gun.estimate, Estimate::Unavailable);
    }

    #[test]
    fn export_recipes_find_alternate_pending_builds_without_helper_recipes() {
        const ITEM: &str = "/Lotus/Weapons/FixtureOrdinary";
        const BP: &str = "/Lotus/Recipes/FixtureOrdinaryBlueprint";
        const ALT: &str = "/Lotus/Recipes/FixtureOrdinaryAlternate";
        let catalog = CatalogIndex::from_wfcd_json(serde_json::json!([
            {"uniqueName":ITEM,"name":"Fixture Ordinary","type":"Rifle","category":"Primary","masterable":true}
        ]).to_string().as_bytes()).unwrap();
        assert!(catalog.helper_recipe(ITEM).is_none());
        let recipes = CraftCatalog::from_export(serde_json::json!({"ExportRecipes": [
            {"uniqueName": BP,"resultType": ITEM,"num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]},
            {"uniqueName": ALT,"resultType": ITEM,"num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]}
        ]}).to_string().as_bytes()).unwrap();
        let payload = serde_json::json!({
            "LastInventorySync":1, "LongGuns":[{"ItemType":"/Lotus/Weapons/Other"}], "XPInfo":[],
            "PendingRecipes":[{"ItemType":ALT,"ItemCount":1}], "Recipes":[]
        });
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let live = MasteryHelperHoldings {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Arc::new(facts),
        };
        let mastery = MasterySlice {
            available: true,
            items: vec![CollectionRow {
                id: ITEM.into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        let rows = query(&mastery, &catalog, None, Some(&live), Some(&recipes));
        assert_eq!(rows[0].state, State::InFoundry);
        assert_eq!(rows[0].in_foundry, 1);
        assert!(rows[0].foundry_complete);
    }

    #[test]
    fn pending_alternative_ingredient_batches_count_once_and_unknown_mappings_stay_partial() {
        const ALT: &str = "/Lotus/Types/Recipes/TestGunAlternate";
        const ALT_PART: &str = "/Lotus/Types/Recipes/TestChassisAlternate";
        let catalog = catalog();
        let recipes = CraftCatalog::from_export(serde_json::json!({"ExportRecipes": [
            {"uniqueName": GUN_BP,"resultType": GUN,"num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]},
            {"uniqueName": ALT,"resultType": GUN,"num":2,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]},
            {"uniqueName": ALT_PART,"resultType": PART,"num":3,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]}
        ]}).to_string().as_bytes()).unwrap();
        let payload = serde_json::json!({"LastInventorySync":1, "LongGuns":[{"ItemType":"/Lotus/Weapons/Other"}], "Recipes":[],
            "PendingRecipes":[{"ItemType":GUN_BP,"ItemCount":1},{"ItemType":ALT,"ItemCount":1},{"ItemType":ALT_PART,"ItemCount":2}],
            "XPInfo":[]});
        let (_, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let slot = catalog
            .helper_recipe(PAIR)
            .unwrap()
            .components
            .iter()
            .find(|slot| slot.path == GUN)
            .unwrap();
        let part = component(slot, &catalog, None, &|_| 0, &facts, Some(&recipes), false);
        assert_eq!(
            (part.required, part.in_foundry, part.missing),
            (2, 3, Some(0))
        );
        assert!(part.foundry_complete);
        let unknown = component(slot, &catalog, None, &|_| 0, &facts, None, false);
        assert_eq!((unknown.in_foundry, unknown.missing), (1, None));
        assert!(!unknown.foundry_complete);
        let slot = catalog
            .helper_recipe(FRAME)
            .unwrap()
            .components
            .iter()
            .find(|slot| slot.path == PART)
            .unwrap();
        let part = component(slot, &catalog, None, &|_| 0, &facts, Some(&recipes), false);
        assert_eq!(part.in_foundry, 6);
        assert_eq!(part.missing, Some(0));
    }

    #[test]
    fn complete_tracked_subtotal_survives_unknown_parent_foundry_state() {
        let catalog = catalog();
        let (mastery, live) = fixture(&catalog, false);
        let prices = PriceTable::from_dump_json(
            br#"{
            "Test Pair Prime Blueprint":[{"order_type":"sell","median":12,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap();
        let rows = query(&mastery, &catalog, Some(&prices), Some(&live), None);
        let pair = rows.iter().find(|row| row.path == PAIR).unwrap();
        assert!(!pair.foundry_complete);
        assert_eq!(pair.estimate, Estimate::Complete(12));
        assert_eq!(
            pair.components
                .as_ref()
                .unwrap()
                .iter()
                .find(|part| part.path == GUN)
                .unwrap()
                .missing,
            None
        );
    }

    #[test]
    fn reset_copy_cap_never_reduces_account_history() {
        const MECH: &str = "/Lotus/Powersuits/EntratiMech/NechroTech";
        let catalog = CatalogIndex::from_wfcd_json(serde_json::json!([
            {"uniqueName":MECH,"name":"Voidrig","type":"Necramech","category":"Warframes","masterable":true}
        ]).to_string().as_bytes()).unwrap();
        let payload = serde_json::json!({
            "LastInventorySync":1,
            "MechSuits":[{"ItemType":MECH,"XP":0,"Polarized":2}],
            "XPInfo":[{"ItemType":MECH,"XP":1_225_000}], "PendingRecipes":[]
        });
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let live = MasteryHelperHoldings {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Arc::new(facts),
        };
        let mastery = MasterySlice {
            available: true,
            items: live.rows.clone(),
            ..Default::default()
        };
        let rows = query(&mastery, &catalog, None, Some(&live), None);
        assert_eq!(rows[0].rank, Some(35));
        assert_eq!(rows[0].rank_cap, Some((34, true)));
        assert_eq!(rows[0].remaining, Some(1000));
    }

    #[test]
    fn missing_pending_section_keeps_whole_item_shortfalls_unknown() {
        let catalog = catalog();
        let (mastery, original) = fixture(&catalog, false);
        for pending in [None, Some(serde_json::json!([{"ItemType":null}]))] {
            let mut payload = serde_json::json!({
                "LastInventorySync":1, "Suits":[], "MiscItems":[], "Recipes":[],
                "LongGuns":[{"ItemType":SWORD}], "XPInfo":[]
            });
            if let Some(pending) = pending {
                payload["PendingRecipes"] = pending;
            }
            let (_, facts) = InventoryJsonDecoder::with_catalog(&catalog)
                .decode_with_facts(payload.to_string().as_bytes())
                .unwrap();
            assert!(!facts.pending_complete());
            let ingredient = RecipeComponent {
                path: FRAME.into(),
                name: "Test Prime".into(),
                image_name: None,
                per_build: 1,
                tradable: false,
                kind: ComponentKind::Ingredient,
            };
            let part = component(&ingredient, &catalog, None, &|_| 0, &facts, None, false);
            assert!(
                part.held_complete,
                "the suit section and blueprint link verify ownership"
            );
            assert_eq!(part.missing, None, "a build may be in the foundry");
            let live = MasteryHelperHoldings {
                rows: Arc::clone(&original.rows),
                facts: Arc::new(facts),
            };
            let rows = query(&mastery, &catalog, None, Some(&live), None);
            let frame = rows.iter().find(|r| r.path == FRAME).unwrap();
            assert_eq!(frame.state, State::Missing);
            assert!(!frame.foundry_complete);
            assert!(!matches!(frame.estimate, Estimate::Complete(_)));
        }
    }

    #[test]
    fn an_unlinked_whole_item_has_unknown_foundry_status() {
        let catalog = catalog();
        let (_, live) = fixture(&catalog, false);
        assert!(live.facts.pending_complete());
        assert!(catalog.helper_recipe(SWORD).is_none());
        let slot = RecipeComponent {
            path: SWORD.into(),
            name: "Paracesis".into(),
            image_name: None,
            per_build: 1,
            tradable: false,
            kind: ComponentKind::Ingredient,
        };
        let part = component(&slot, &catalog, None, &|_| 0, &live.facts, None, false);
        assert!(!part.foundry_complete);
        assert_eq!(part.missing, None);
    }

    #[test]
    fn generic_slot_names_never_supply_an_unrelated_market_quote() {
        let data = serde_json::json!([{"uniqueName":"/Lotus/Powersuits/Ordinary/Ordinary",
            "name":"Ordinary","type":"Warframe","category":"Warframes","masterable":true,
            "components":[{"uniqueName":"/Lotus/Types/Recipes/OrdinaryBlueprint",
                "name":"Blueprint","tradable":true}]}]);
        let catalog = CatalogIndex::from_wfcd_json(data.to_string().as_bytes()).unwrap();
        let recipe = catalog
            .helper_recipe("/Lotus/Powersuits/Ordinary/Ordinary")
            .unwrap();
        assert!(catalog.resolve(&recipe.components[0].path).is_none());
        let prices = PriceTable::from_dump_json(
            br#"{
            "Blueprint":[{"order_type":"sell","median":17,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap();
        assert_eq!(prices.price_for("Blueprint"), Some(17));
        let part = component(
            &recipe.components[0],
            &catalog,
            Some(&prices),
            &|_| 0,
            &warframe_acquisition::MasteryFacts::default(),
            None,
            false,
        );
        assert_eq!(
            part.unit_price, None,
            "a generic slot label is not a market identity"
        );
    }

    #[test]
    fn pending_recipe_coverage_withholds_held_counts_without_double_counting() {
        let catalog = catalog();
        for pending in [None, Some(serde_json::json!([{"ItemType":null}]))] {
            let mut payload = serde_json::json!({"LastInventorySync":1,"Suits":[],"MiscItems":[],
            "LongGuns":[{"ItemType":SWORD}], "XPInfo":[], "Recipes":[
                {"ItemType":FRAME_BP,"ItemCount":1},{"ItemType":ALIAS,"ItemCount":1}
            ]});
            if let Some(pending) = pending {
                payload["PendingRecipes"] = pending;
            }
            let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
                .decode_with_facts(payload.to_string().as_bytes())
                .unwrap();
            let rows: Vec<CollectionRow> =
                snapshot.entries().iter().map(CollectionRow::from).collect();
            let quantity = |path: &str| {
                rows.iter()
                    .filter(|row| row.catalog_path() == path)
                    .map(|row| row.quantity)
                    .sum()
            };
            for slot in &catalog.helper_recipe(FRAME).unwrap().components {
                if slot.path != FRAME_BP && slot.path != PART {
                    continue;
                }
                let part = component(slot, &catalog, None, &quantity, &facts, None, false);
                assert_eq!(
                    part.held, None,
                    "recipe stacks can include unknown pending builds"
                );
                assert!(!part.foundry_complete);
                assert_eq!(
                    part.missing,
                    Some(0),
                    "one owned-or-in-progress copy is observed"
                );
            }
        }
        let payload = serde_json::json!({"LastInventorySync":1,"Suits":[],"MiscItems":[],
            "LongGuns":[{"ItemType":SWORD}], "XPInfo":[],
            "Recipes":[{"ItemType":FRAME_BP,"ItemCount":2}],
            "PendingRecipes":[{"ItemType":FRAME_BP,"ItemCount":1},{"ItemType":null}]
        });
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(payload.to_string().as_bytes())
            .unwrap();
        let rows: Vec<CollectionRow> = snapshot.entries().iter().map(CollectionRow::from).collect();
        let quantity = |path: &str| {
            rows.iter()
                .filter(|row| row.catalog_path() == path)
                .map(|row| row.quantity)
                .sum()
        };
        let mut slot = catalog
            .helper_recipe(FRAME)
            .unwrap()
            .components
            .iter()
            .find(|slot| slot.path == FRAME_BP)
            .unwrap()
            .clone();
        slot.per_build = 3;
        let part = component(&slot, &catalog, None, &quantity, &facts, None, false);
        assert_eq!((part.held, part.in_foundry, part.missing), (None, 1, None));
    }

    #[test]
    fn partial_inventory_and_prices_never_invent_shortfalls_or_mastery() {
        let catalog = catalog();
        let (mastery, live) = fixture(&catalog, true);
        let rows = query(&mastery, &catalog, None, Some(&live), None);
        let sword = rows.iter().find(|row| row.path == SWORD).unwrap();
        assert_eq!(
            (sword.state, sword.rank, sword.rank_complete),
            (State::OwnedUnknown, Some(35), false)
        );
        let gun = rows.iter().find(|row| row.path == GUN).unwrap();
        let blade = gun
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == BLADE)
            .unwrap();
        assert_eq!(blade.missing, None);
        assert!(!blade.held_complete);
        assert_eq!(gun.estimate, Estimate::Unavailable);
        assert!(
            query(&mastery, &catalog, None, None, None).is_empty(),
            "withdrawn live evidence must erase the helper"
        );
        let mut unavailable = mastery.clone();
        unavailable.available = false;
        assert!(query(&unavailable, &catalog, None, Some(&live), None).is_empty());
    }

    #[test]
    fn partial_quote_only_counts_known_verified_shortfalls() {
        let catalog = catalog();
        let (mastery, live) = fixture(&catalog, false);
        let prices = PriceTable::from_dump_json(
            br#"{
            "Test Pair Prime Blueprint":[{"order_type":"sell","median":12,"volume":4}],
            "Test Prime Blueprint":[{"order_type":"sell","median":8,"volume":4}]
        }"#,
            "2026-07-27",
        )
        .unwrap();
        let recipes = recipes();
        let rows = query(
            &mastery,
            &catalog,
            Some(&prices),
            Some(&live),
            Some(&recipes),
        );
        let frame = rows.iter().find(|row| row.path == FRAME).unwrap();
        assert_eq!(frame.estimate, Estimate::Partial(8));
        let pair = rows.iter().find(|row| row.path == PAIR).unwrap();
        assert_eq!(pair.estimate, Estimate::Complete(12));
        assert!(
            pair.components
                .as_ref()
                .unwrap()
                .iter()
                .any(|c| c.kind == ComponentKind::Ingredient && c.missing == Some(2))
        );
    }

    #[test]
    fn vandal_recipe_prices_each_missing_weapon_part_and_never_uses_the_set_quote() {
        const WEAPON: &str = "/Lotus/Weapons/Tenno/Rifle/VandalSniperRifle";
        const BP: &str = "/Lotus/Types/Recipes/Weapons/SnipetronVandalBlueprint";
        const BARREL: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalBarrel";
        const RECEIVER: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalReceiver";
        const STOCK: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/SnipetronVandalStock";
        let catalog = CatalogIndex::from_wfcd_json(
            serde_json::json!([{
                "uniqueName": WEAPON, "name": "Snipetron Vandal", "type": "Sniper",
                "category": "Primary", "masterable": true, "components": [
                    {"uniqueName": BP, "name": "Blueprint", "tradable": true},
                    {"uniqueName": BARREL, "name": "Barrel", "tradable": true},
                    {"uniqueName": RECEIVER, "name": "Receiver", "tradable": true},
                    {"uniqueName": STOCK, "name": "Stock", "tradable": true}
                ]
            }])
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let crafting = CraftCatalog::from_export(
            serde_json::json!({"ExportRecipes": [{
                "uniqueName": BP, "resultType": WEAPON, "num": 1,
                "consumeOnUse": true, "buildPrice": 1, "buildTime": 1, "ingredients": []
            }]})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let mastery = MasterySlice {
            available: true,
            items: vec![CollectionRow {
                id: WEAPON.to_owned(),
                ..CollectionRow::default()
            }]
            .into(),
            ..MasterySlice::default()
        };
        let holdings = |misc_items: serde_json::Value, recipes: serde_json::Value| {
            let payload = serde_json::json!({
                "LastInventorySync": 1, "LongGuns": [{"ItemType": "/Lotus/Weapons/Other"}], "XPInfo": [],
                "MiscItems": misc_items, "Recipes": recipes, "PendingRecipes": []
            });
            let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
                .decode_with_facts(payload.to_string().as_bytes())
                .unwrap();
            MasteryHelperHoldings {
                rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
                facts: Arc::new(facts),
            }
        };
        let prices = |records: serde_json::Value| {
            PriceTable::from_dump_json(records.to_string().as_bytes(), "2026-11-25").unwrap()
        };
        let sell = |value| serde_json::json!([{"order_type":"sell", "median":value}]);
        let all_prices = prices(serde_json::json!({
            "Snipetron Vandal Set": sell(50),
            "Snipetron Vandal Blueprint": sell(8),
            "Snipetron Vandal Barrel": sell(18),
            "Snipetron Vandal Receiver": sell(10),
            "Snipetron Vandal Stock": sell(19)
        }));
        let partially_owned = holdings(
            serde_json::json!([{"ItemType": BARREL, "ItemCount": 1}]),
            serde_json::json!([{"ItemType": BP, "ItemCount": 1}]),
        );
        let rows = query(
            &mastery,
            &catalog,
            Some(&all_prices),
            Some(&partially_owned),
            Some(&crafting),
        );
        let row = &rows[0];
        assert_eq!(row.estimate, Estimate::Complete(29));
        let parts = row.components.as_ref().unwrap();
        assert_eq!(parts.len(), 4);
        assert_eq!(
            parts.iter().find(|p| p.path == BARREL).unwrap().missing,
            Some(0)
        );
        let stock = parts.iter().find(|p| p.path == STOCK).unwrap();
        assert_eq!(
            (&*stock.name, stock.missing, stock.unit_price),
            ("Snipetron Vandal Stock", Some(1), Some(19))
        );

        let mixed_prices = prices(serde_json::json!({
            "Snipetron Vandal Set": sell(50), "Snipetron Vandal Receiver": sell(10)
        }));
        let mixed = query(
            &mastery,
            &catalog,
            Some(&mixed_prices),
            Some(&partially_owned),
            Some(&crafting),
        );
        assert_eq!(mixed[0].estimate, Estimate::Partial(10));
        let set_only = prices(serde_json::json!({
            "Snipetron Vandal Set": sell(50), "Snipetron Vandal": sell(40)
        }));
        let missing = query(
            &mastery,
            &catalog,
            Some(&set_only),
            Some(&partially_owned),
            Some(&crafting),
        );
        assert_eq!(missing[0].estimate, Estimate::Unavailable);
        assert!(
            missing[0]
                .components
                .as_ref()
                .unwrap()
                .iter()
                .all(|p| p.unit_price.is_none())
        );

        let all_held = holdings(
            serde_json::json!([
                {"ItemType": BARREL, "ItemCount": 1},
                {"ItemType": RECEIVER, "ItemCount": 1},
                {"ItemType": STOCK, "ItemCount": 1}
            ]),
            serde_json::json!([{"ItemType": BP, "ItemCount": 1}]),
        );
        let complete = query(
            &mastery,
            &catalog,
            Some(&set_only),
            Some(&all_held),
            Some(&crafting),
        );
        assert_eq!(complete[0].estimate, Estimate::Complete(0));

        let partial = holdings(
            serde_json::json!([{"ItemType": null}]),
            serde_json::json!([]),
        );
        let unknown = query(
            &mastery,
            &catalog,
            Some(&all_prices),
            Some(&partial),
            Some(&crafting),
        );
        assert_eq!(unknown[0].estimate, Estimate::Partial(8));
        assert!(
            unknown[0]
                .components
                .as_ref()
                .unwrap()
                .iter()
                .filter(|p| p.kind == ComponentKind::Part)
                .all(|p| p.missing.is_none())
        );
    }

    #[test]
    fn prime_estimates_use_exact_parts_and_reorder_with_owned_copies_and_pending() {
        const GUN: &str = "/Lotus/Weapons/Tenno/Pistol/AfurisPrime";
        const BP: &str = "/Lotus/Types/Recipes/Weapons/AfurisPrimeBlueprint";
        const BARREL: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/AfurisPrimeBarrel";
        const FRAME: &str = "/Lotus/Powersuits/Citrine/CitrinePrime";
        const FRAME_BP: &str = "/Lotus/Types/Recipes/CitrinePrimeBlueprint";
        const HELMET: &str = "/Lotus/Types/Recipes/CitrinePrimeHelmetComponent";
        const HELMET_BP: &str = "/Lotus/Types/Recipes/CitrinePrimeHelmetBlueprint";
        let catalog = CatalogIndex::from_wfcd_json(serde_json::json!([
            {"uniqueName":GUN,"name":"Afuris Prime","type":"Pistol","category":"Secondary","masterable":true,"components":[
                {"uniqueName":BP,"name":"Blueprint","tradable":true,"ducats":45},
                {"uniqueName":BARREL,"name":"Barrel","itemCount":2,"tradable":true,"ducats":15}]},
            {"uniqueName":FRAME,"name":"Citrine Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
                {"uniqueName":FRAME_BP,"name":"Blueprint","tradable":true,"ducats":45},
                {"uniqueName":HELMET,"name":"Neuroptics","tradable":true,"ducats":15}]}
        ]).to_string().as_bytes()).unwrap();
        let craft = CraftCatalog::from_export(serde_json::json!({"ExportRecipes":[
            {"uniqueName":BP,"resultType":GUN,"num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":FRAME_BP,"resultType":FRAME,"num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}).to_string().as_bytes()).unwrap();
        let mastery = MasterySlice {
            available: true,
            items: [GUN, FRAME]
                .iter()
                .map(|id| CollectionRow {
                    id: (*id).to_owned(),
                    ..CollectionRow::default()
                })
                .collect(),
            ..MasterySlice::default()
        };
        let holdings = |misc: serde_json::Value,
                        recipes: serde_json::Value,
                        pending: serde_json::Value| {
            let mut misc = misc;
            misc.as_array_mut()
                .unwrap()
                .push(serde_json::json!({"ItemType":"/Lotus/Items/FixtureResource","ItemCount":1}));
            let payload = serde_json::json!({"LastInventorySync":1,"Suits":[],"Pistols":[],"XPInfo":[],
                "MiscItems":misc,"Recipes":recipes,"PendingRecipes":pending});
            let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
                .decode_with_facts(payload.to_string().as_bytes())
                .unwrap();
            MasteryHelperHoldings {
                rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
                facts: Arc::new(facts),
            }
        };
        let mut prices = PriceTable::from_dump_json(
            br#"{
            "Afuris Prime Blueprint":[{"order_type":"sell","median":22}],
            "Citrine Prime Blueprint":[{"order_type":"sell","median":8}],
            "Citrine Prime Neuroptics Blueprint":[{"order_type":"sell","median":25}],
            "Citrine Prime Neuroptics":[{"order_type":"sell","median":2}]
        }"#,
            "2026-11-25",
        )
        .unwrap();
        let previous = PriceTable::from_dump_json(
            br#"{"Afuris Prime Barrel":[{"order_type":"sell","median":6}]}"#,
            "2026-11-24",
        )
        .unwrap();
        prices.adopt(&previous);
        let empty = holdings(
            serde_json::json!([]),
            serde_json::json!([]),
            serde_json::json!([]),
        );
        let rows = query(
            &mastery,
            &catalog,
            Some(&prices),
            Some(&empty),
            Some(&craft),
        );
        assert_eq!(
            (rows[0].path.as_str(), rows[0].estimate),
            (FRAME, Estimate::Complete(33))
        );
        assert_eq!(
            (rows[1].path.as_str(), rows[1].estimate),
            (GUN, Estimate::Complete(34))
        );
        let neuro = rows[0]
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == HELMET)
            .unwrap();
        assert_eq!(
            (neuro.name.as_str(), neuro.unit_price),
            ("Citrine Prime Neuroptics Blueprint", Some(25))
        );

        let owned = holdings(
            serde_json::json!([{"ItemType":BARREL,"ItemCount":1}]),
            serde_json::json!([]),
            serde_json::json!([]),
        );
        let rows = query(
            &mastery,
            &catalog,
            Some(&prices),
            Some(&owned),
            Some(&craft),
        );
        assert_eq!(
            (rows[0].path.as_str(), rows[0].estimate),
            (GUN, Estimate::Complete(28))
        );
        let barrel = rows[0]
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == BARREL)
            .unwrap();
        assert_eq!(
            (barrel.required, barrel.held, barrel.missing),
            (2, Some(1), Some(1))
        );

        let pending = holdings(
            serde_json::json!([]),
            serde_json::json!([{"ItemType":HELMET_BP,"ItemCount":1}]),
            serde_json::json!([{"ItemType":HELMET_BP,"ItemCount":1}]),
        );
        let rows = query(
            &mastery,
            &catalog,
            Some(&prices),
            Some(&pending),
            Some(&craft),
        );
        let frame = rows.iter().find(|r| r.path == FRAME).unwrap();
        assert_eq!(frame.estimate, Estimate::Complete(8));
        let neuro = frame
            .components
            .as_ref()
            .unwrap()
            .iter()
            .find(|c| c.path == HELMET)
            .unwrap();
        assert_eq!(
            (neuro.held, neuro.in_foundry, neuro.missing),
            (Some(0), 1, Some(0))
        );

        let ambiguous = PriceTable::from_dump_json(
            br#"{
            "Citrine Prime Blueprint":[{"order_type":"sell","median":8}],
            "Citrine Prime Neuroptics":[{"order_type":"sell","median":2}]
        }"#,
            "2026-11-25",
        )
        .unwrap();
        let rows = query(
            &mastery,
            &catalog,
            Some(&ambiguous),
            Some(&empty),
            Some(&craft),
        );
        let frame = rows.iter().find(|r| r.path == FRAME).unwrap();
        assert_eq!(frame.estimate, Estimate::Partial(8));
        assert!(
            frame
                .components
                .as_ref()
                .unwrap()
                .iter()
                .find(|c| c.path == HELMET)
                .unwrap()
                .unit_price
                .is_none()
        );
    }
}
