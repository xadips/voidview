//! Public recipe trees with independent, live-only inventory evidence.

use std::collections::{BTreeMap, BTreeSet};

use warframe_acquisition::{
    CatalogIndex, CraftCatalog, CraftRecipe, InventoryWeaponSection, MasteryFacts,
};

use crate::collection::MasteryHelperHoldings;

/// A Foundry catalogue selection, including adjacent rows for UI artwork warming.
#[derive(Clone, Debug)]
pub struct CatalogueSelection {
    query: crate::collection::CollectionQuery,
    rows: Vec<crate::collection::CollectionRow>,
    pub page_count: usize,
    pub total_entries: usize,
}

impl CatalogueSelection {
    pub fn query(&self) -> &crate::collection::CollectionQuery {
        &self.query
    }

    pub fn rows(&self) -> &[crate::collection::CollectionRow] {
        &self.rows
    }

    pub fn matching(&self) -> usize {
        self.rows.len()
    }

    pub fn page_rows(&self) -> &[crate::collection::CollectionRow] {
        let start = (self.query.page - 1) * crate::collection::PAGE_SIZE;
        let end = (start + crate::collection::PAGE_SIZE).min(self.rows.len());
        &self.rows[start..end]
    }
}

/// Select craftable classified equipment independently of Collection's current page.
pub fn catalogue_query(
    catalog: Option<&CatalogIndex>,
    recipes: Option<&CraftCatalog>,
    query: &crate::collection::CollectionQuery,
) -> CatalogueSelection {
    catalogue_query_with_holdings(catalog, recipes, query, None)
}

/// Query Foundry against its displayed inventory, applying ownership before paging.
pub fn catalogue_query_with_holdings(
    catalog: Option<&CatalogIndex>,
    recipes: Option<&CraftCatalog>,
    query: &crate::collection::CollectionQuery,
    holdings: Option<&MasteryHelperHoldings>,
) -> CatalogueSelection {
    use crate::collection::{
        Category, ChecklistGroup, ChecklistMastery, ChecklistOwnership, CollectionRow,
        MasteryFilter, Ownership, page_count,
    };
    use warframe_acquisition::EquipmentGroup;

    let mut rows = Vec::new();
    let owned: std::collections::HashSet<_> = holdings
        .into_iter()
        .flat_map(|holdings| holdings.rows.iter())
        .filter(|row| row.quantity > 0)
        .map(|row| row.catalog_path())
        .collect();
    let mut total_entries = 0;
    let needle = query.search.trim().to_lowercase();
    if let (Some(catalog), Some(recipes)) = (catalog, recipes) {
        // These two incubator supplies are catalogue entries without an equipment category.
        // Their exported recipes are Foundry builds, unlike incubation itself.
        let incubator_supplies = [
            "/Lotus/Types/Game/KubrowPet/EggHatcher",
            "/Lotus/Types/Game/KubrowPet/BlankTraitPrint",
        ];
        let supplies = incubator_supplies.into_iter().filter_map(|path| {
            catalog
                .resolve(path)
                .filter(|metadata| metadata.category().is_none())
                .map(|metadata| (path, metadata))
        });
        for (path, metadata) in catalog.classified_items().chain(supplies) {
            let group = match catalog.equipment_group(path) {
                Some(EquipmentGroup::Primary) => ChecklistGroup::Primary,
                Some(EquipmentGroup::Secondary) => ChecklistGroup::Secondary,
                Some(EquipmentGroup::Melee) => ChecklistGroup::Melee,
                Some(EquipmentGroup::Archwing) => ChecklistGroup::Archwing,
                Some(EquipmentGroup::OtherWeapon) => ChecklistGroup::OtherWeapons,
                None if metadata.category() == Some(Category::Companion)
                    || incubator_supplies.contains(&path) =>
                {
                    ChecklistGroup::Companions
                }
                None if metadata.category() == Some(Category::Frame) => ChecklistGroup::Warframes,
                None if metadata.category() == Some(Category::Vehicle) => ChecklistGroup::Vehicles,
                None if metadata.category() == Some(Category::Weapon) => {
                    ChecklistGroup::OtherWeapons
                }
                None => continue,
            };
            if query
                .checklist_group
                .is_some_and(|selected| selected != group)
                || recipes.recipes(path).is_empty()
            {
                continue;
            }
            total_entries += 1;
            if !metadata.name().to_lowercase().contains(&needle) {
                continue;
            }
            let is_owned = owned.contains(path);
            let is_mastered = holdings.is_some_and(|holdings| {
                metadata.masterable()
                    && metadata.max_rank() > 0
                    && metadata
                        .category()
                        .and_then(|category| {
                            warframe_acquisition::mastery_rank(
                                category,
                                holdings.facts.xp(path),
                                metadata.max_rank(),
                            )
                        })
                        .is_some_and(|rank| rank >= metadata.max_rank())
            });
            let matches = match (query.ownership, query.mastery) {
                (Ownership::Owned, MasteryFilter::Mastered) => is_owned || is_mastered,
                (Ownership::Owned, _) => is_owned,
                (_, MasteryFilter::Mastered) | (Ownership::Mastered, _) => is_mastered,
                _ => true,
            };
            if !matches {
                continue;
            }
            rows.push(CollectionRow {
                id: path.to_owned(),
                name: metadata.name().to_owned(),
                category: metadata.category(),
                checklist_group: group,
                checklist_ownership: if is_owned {
                    ChecklistOwnership::Owned
                } else {
                    ChecklistOwnership::Unknown
                },
                checklist_mastery: if is_mastered {
                    ChecklistMastery::Mastered
                } else {
                    ChecklistMastery::Unknown
                },
                mastered: is_mastered,
                image_name: metadata.image_name().map(str::to_owned),
                ..CollectionRow::default()
            });
        }
    }
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    let page_count = page_count(rows.len());
    let mut query = query.clone();
    query.page = query.page.clamp(1, page_count);
    CatalogueSelection {
        query,
        rows,
        page_count,
        total_entries,
    }
}

const MAX_DEPTH: usize = 8;
const MAX_NODES: usize = 200;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CraftItem {
    pub path: String,
    pub name: String,
    pub required: u32,
    /// A positive value can be a lower bound when partial. Zero with incomplete coverage is the
    /// recorded count in a readable legacy save, not proof of absence in the original inventory.
    pub held: Option<u32>,
    pub held_complete: bool,
    pub pending: Option<u32>,
    pub pending_complete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CraftNode {
    pub item: CraftItem,
    /// Observed copies of recipes that produce this component, distinct from the component.
    pub blueprint_held: Option<u32>,
    pub blueprint_held_complete: bool,
    pub recipes: Vec<CraftBranch>,
    /// The source or recursion limit left requirements incomplete.
    pub incomplete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CraftBranch {
    pub blueprint: CraftItem,
    pub reusable: bool,
    pub always_available: bool,
    pub output: u32,
    pub credits: u32,
    pub duration_seconds: u32,
    pub ingredients: Vec<CraftNode>,
    pub incomplete: bool,
}

fn path_label(path: &str) -> String {
    let raw = path.rsplit('/').next().unwrap_or("Unknown item");
    let mut label = String::new();
    let mut previous = None;
    for current in raw.chars() {
        if current == '_' {
            label.push(' ');
        } else {
            if current.is_ascii_uppercase()
                && previous.is_some_and(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            {
                label.push(' ');
            }
            label.push(current);
        }
        previous = Some(current);
    }
    label
}

struct Traversal {
    seen: BTreeSet<String>,
    remaining: usize,
    recursive: bool,
}

/// Projection of public recipes and a single verified live inventory, if available.
pub struct Projector<'a> {
    recipes: &'a CraftCatalog,
    catalog: Option<&'a CatalogIndex>,
    facts: Option<&'a MasteryFacts>,
    quantities: BTreeMap<&'a str, u32>,
}

impl<'a> Projector<'a> {
    pub fn new(
        recipes: &'a CraftCatalog,
        catalog: Option<&'a CatalogIndex>,
        holdings: Option<&'a MasteryHelperHoldings>,
    ) -> Self {
        let mut quantities = BTreeMap::<&str, u32>::new();
        if let Some(holdings) = holdings {
            for row in holdings.rows.iter() {
                let count = quantities.entry(row.catalog_path()).or_default();
                *count = count.saturating_add(row.quantity);
            }
        }
        Self {
            recipes,
            catalog,
            facts: holdings.map(|holdings| holdings.facts.as_ref()),
            quantities,
        }
    }

    /// Direct requirements for card summaries. Each alternative stays separate.
    pub fn summary(&self, result: &str) -> Vec<CraftBranch> {
        self.project(result, false)
    }

    /// Nested recipe alternatives for one result. Counts are branch-local.
    pub fn tree(&self, result: &str) -> Vec<CraftBranch> {
        self.project(result, true)
    }

    fn project(&self, result: &str, recursive: bool) -> Vec<CraftBranch> {
        let label = self.name(result, &path_label(result));
        let mut traversal = Traversal {
            seen: BTreeSet::new(),
            remaining: MAX_NODES,
            recursive,
        };
        self.branches(result, &label, 1, 0, &mut traversal)
    }

    fn name(&self, path: &str, fallback: &str) -> String {
        let name = self.catalog.and_then(|catalog| {
            catalog
                .resolve(path)
                .map(|metadata| metadata.name())
                .or_else(|| catalog.component_name(path))
        });
        name.map_or_else(
            || fallback.to_owned(),
            |name| {
                if name == "Blueprint" && fallback.ends_with("Blueprint") {
                    fallback.to_owned()
                } else {
                    name.to_owned()
                }
            },
        )
    }

    fn complete(&self, category: Option<&str>, blueprint: bool) -> bool {
        let Some(facts) = self.facts else {
            return false;
        };
        if blueprint {
            return facts.blueprint_stacks_complete();
        }
        match category {
            Some("MiscItems") => facts.misc_stacks_complete(),
            Some("LongGuns") => facts.weapon_absence_known(InventoryWeaponSection::LongGuns),
            Some("Pistols") => facts.weapon_absence_known(InventoryWeaponSection::Pistols),
            Some("Melee") => facts.weapon_absence_known(InventoryWeaponSection::Melee),
            Some("SpaceGuns") => facts.weapon_absence_known(InventoryWeaponSection::SpaceGuns),
            Some("SpaceMelee") => facts.weapon_absence_known(InventoryWeaponSection::SpaceMelee),
            Some("SentinelWeapons") => {
                facts.weapon_absence_known(InventoryWeaponSection::SentinelWeapons)
            }
            _ => false,
        }
    }

    fn item(
        &self,
        path: &str,
        fallback: &str,
        required: u32,
        category: Option<&str>,
        blueprint: bool,
    ) -> CraftItem {
        let (held, complete) = self.holding(path, category, blueprint);
        let (pending, pending_complete) = self.pending(path);
        CraftItem {
            path: path.to_owned(),
            name: self.name(path, fallback),
            required,
            held,
            held_complete: complete,
            pending,
            pending_complete,
        }
    }

    fn holding(&self, path: &str, category: Option<&str>, blueprint: bool) -> (Option<u32>, bool) {
        let Some(facts) = self.facts else {
            return (None, false);
        };
        let section = if blueprint { Some("Recipes") } else { category };
        if let Some((count, known)) = section.and_then(|section| facts.foundry_count(section, path))
        {
            if blueprint {
                // Recipes include copies committed to pending builds.
                let Some((pending, pending_known)) = facts.foundry_count("PendingRecipes", path)
                else {
                    return (None, false);
                };
                if pending > count {
                    return (None, false);
                }
                if count == 0 && known {
                    return (Some(0), true);
                }
                if !pending_known {
                    return (None, false);
                }
                let available = count - pending;
                return ((known || available > 0).then_some(available), known);
            }
            return ((known || count > 0).then_some(count), known);
        }
        // Older snapshots retain only the original whole-section coverage and merged counts.
        // A missing row in a readable legacy MiscItems section records zero, but a discarded
        // malformed stack could also have produced that row. Only complete stack coverage can
        // turn that recorded zero into a confirmed absence. A recorded zero row is unreliable.
        if !blueprint
            && category == Some("MiscItems")
            && !self.quantities.contains_key(path)
            && facts.misc_items_readable()
        {
            return (Some(0), facts.misc_stacks_complete());
        }
        let complete = self.complete(category, blueprint);
        let observed = self.quantities.get(path).copied().unwrap_or(0);
        let held = if blueprint && !facts.pending_complete() {
            None
        } else {
            (complete || observed > 0).then_some(observed)
        };
        (held, complete)
    }

    fn pending(&self, path: &str) -> (Option<u32>, bool) {
        let Some(facts) = self.facts else {
            return (None, false);
        };
        let mut complete = true;
        let count = self
            .recipes
            .recipes(path)
            .iter()
            .fold(0_u32, |sum, recipe| {
                let (count, known) = facts
                    .foundry_count("PendingRecipes", &recipe.blueprint)
                    .unwrap_or_else(|| {
                        (facts.pending(&recipe.blueprint), facts.pending_complete())
                    });
                let total = count
                    .checked_mul(recipe.output)
                    .and_then(|count| sum.checked_add(count));
                complete &= known && total.is_some();
                total.unwrap_or(u32::MAX)
            });
        (Some(count), complete)
    }

    fn branches(
        &self,
        path: &str,
        label: &str,
        required: u32,
        depth: usize,
        traversal: &mut Traversal,
    ) -> Vec<CraftBranch> {
        if !traversal.seen.insert(path.to_owned()) {
            return Vec::new();
        }
        let mut branches = Vec::new();
        for recipe in self.recipes.recipes(path) {
            if traversal.remaining == 0 {
                if let Some(last) = branches.last_mut() {
                    let last: &mut CraftBranch = last;
                    last.incomplete = true;
                }
                break;
            }
            traversal.remaining -= 1;
            branches.push(self.branch(recipe, label, required, depth, traversal));
        }
        traversal.seen.remove(path);
        branches
    }

    fn branch(
        &self,
        recipe: &CraftRecipe,
        label: &str,
        required: u32,
        depth: usize,
        traversal: &mut Traversal,
    ) -> CraftBranch {
        let builds = required.div_ceil(recipe.output);
        let blueprint_name = format!("{label} Blueprint");
        let blueprint_count = if recipe.consumes_blueprint { builds } else { 1 };
        let mut blueprint = self.item(
            &recipe.blueprint,
            &blueprint_name,
            blueprint_count,
            None,
            true,
        );
        if recipe.always_available {
            blueprint.held = Some(blueprint_count);
            blueprint.held_complete = true;
        }
        let mut incomplete = recipe.has_secret_ingredients;
        let mut ingredients = Vec::new();
        for input in &recipe.ingredients {
            if traversal.remaining == 0 {
                incomplete = true;
                break;
            }
            traversal.remaining -= 1;
            let count = match input.count.checked_mul(builds) {
                Some(count) => count,
                None => {
                    incomplete = true;
                    u32::MAX
                }
            };
            let fallback = self
                .catalog
                .and_then(|catalog| catalog.helper_recipe(&recipe.result))
                .and_then(|parent| {
                    parent
                        .components
                        .iter()
                        .find(|slot| slot.path == input.path)
                })
                .map(|slot| slot.name.as_str())
                .or_else(|| {
                    self.catalog
                        .and_then(|catalog| catalog.component_name(&input.path))
                });
            let fallback_name = fallback.map_or_else(|| path_label(&input.path), str::to_owned);
            let item = self.item(
                &input.path,
                &fallback_name,
                count,
                input.category.as_deref(),
                false,
            );
            let has_recipe = !self.recipes.recipes(&input.path).is_empty();
            let (blueprint_held, blueprint_held_complete) = self
                .recipes
                .recipes(&input.path)
                .iter()
                .filter(|recipe| !recipe.always_available)
                .fold((0_u32, self.facts.is_some()), |(sum, complete), recipe| {
                    let (held, known) = self.holding(&recipe.blueprint, None, true);
                    let total = sum.checked_add(held.unwrap_or(0));
                    (
                        total.unwrap_or(u32::MAX),
                        complete && known && total.is_some(),
                    )
                });
            let limited = traversal.recursive
                && has_recipe
                && (depth + 1 >= MAX_DEPTH || traversal.seen.contains(&input.path));
            let recipes =
                if traversal.recursive && has_recipe && !limited && traversal.remaining > 0 {
                    self.branches(&input.path, &item.name, count, depth + 1, traversal)
                } else {
                    Vec::new()
                };
            ingredients.push(CraftNode {
                item,
                blueprint_held: (blueprint_held > 0).then_some(blueprint_held),
                blueprint_held_complete,
                recipes,
                incomplete: limited
                    || (traversal.recursive && has_recipe && traversal.remaining == 0),
            });
        }
        let credits = match recipe.credits.checked_mul(builds) {
            Some(credits) => credits,
            None => {
                incomplete = true;
                u32::MAX
            }
        };
        CraftBranch {
            blueprint,
            reusable: !recipe.consumes_blueprint,
            always_available: recipe.always_available,
            output: recipe.output,
            credits,
            duration_seconds: recipe.duration_seconds,
            ingredients,
            incomplete,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::collection::CollectionRow;
    use warframe_acquisition::InventoryJsonDecoder;

    fn recipes() -> CraftCatalog {
        let json = serde_json::json!({"ExportRecipes": [
            {"uniqueName":"/Lotus/Recipes/FrameBP","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":200,"buildTime":30,
             "ingredients":[{"ItemType":"/Lotus/Recipes/Chassis","ItemCount":1,"ProductCategory":"MiscItems"},
                            {"ItemType":"/Lotus/Items/Resource","ItemCount":100,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Recipes/ChassisBP","resultType":"/Lotus/Recipes/Chassis","num":1,"consumeOnUse":true,"buildPrice":50,"buildTime":10,
             "ingredients":[{"ItemType":"/Lotus/Items/Resource","ItemCount":25,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Recipes/AlternativeBP","resultType":"/Lotus/Recipes/Chassis","num":2,"consumeOnUse":false,"buildPrice":50,"buildTime":10,
             "ingredients":[{"ItemType":"/Lotus/Frame/Test","ItemCount":1,"ProductCategory":"MiscItems"}]}
        ]});
        CraftCatalog::from_export(json.to_string().as_bytes()).unwrap()
    }

    fn holdings(partial: bool) -> MasteryHelperHoldings {
        let mut json = serde_json::json!({
            "LastInventorySync":1,
            "MiscItems":[{"ItemType":"/Lotus/Items/Resource","ItemCount":50}],
            "Recipes":[{"ItemType":"/Lotus/Recipes/FrameBP","ItemCount":2},
                       {"ItemType":"/Lotus/Recipes/ChassisBP","ItemCount":2}],
            "PendingRecipes":[{"ItemType":"/Lotus/Recipes/ChassisBP","ItemCount":1}]
        });
        if partial {
            json["MiscItems"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"ItemType":null}));
        }
        let (snapshot, facts) = InventoryJsonDecoder::default()
            .decode_with_facts(json.to_string().as_bytes())
            .unwrap();
        MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        }
    }

    #[test]
    fn foundry_catalogue_query_orders_clamps_and_counts() {
        use crate::collection::{ChecklistGroup, CollectionQuery, PAGE_SIZE};
        let mut items = Vec::new();
        let mut recipes = Vec::new();
        for i in 0..(PAGE_SIZE + 2) {
            let path = format!("/Lotus/Weapons/Test/{i:03}");
            // Equal case-insensitive names must have a deterministic path tie-breaker.
            let name = if i < 2 {
                "same".to_owned()
            } else {
                format!("Weapon {i:03}")
            };
            items.push(serde_json::json!({"uniqueName": path, "name": name,
                "type": "Rifle", "category": "Primary", "masterable": true}));
            recipes.push(
                serde_json::json!({"uniqueName": format!("/Lotus/Recipes/{i:03}"),
                "resultType": path, "num": 1, "consumeOnUse": true,
                "buildPrice": 1, "buildTime": 1, "ingredients": []}),
            );
        }
        items.push(
            serde_json::json!({"uniqueName": "/Lotus/Weapons/Test/NoRecipe",
            "name": "No Recipe", "type": "Rifle", "category": "Primary", "masterable": true}),
        );
        items.push(serde_json::json!({"uniqueName": "/Lotus/Weapons/Test/Pistol",
            "name": "Fixture Pistol", "type": "Pistol", "category": "Secondary", "masterable": true}));
        recipes.push(serde_json::json!({"uniqueName": "/Lotus/Recipes/Pistol",
            "resultType": "/Lotus/Weapons/Test/Pistol", "num": 1, "consumeOnUse": true,
            "buildPrice": 1, "buildTime": 1, "ingredients": []}));
        let catalog = CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap();
        let recipes = CraftCatalog::from_export(
            &serde_json::to_vec(&serde_json::json!({"ExportRecipes": recipes})).unwrap(),
        )
        .unwrap();
        let mut query = CollectionQuery {
            checklist_group: Some(ChecklistGroup::Primary),
            page: 99,
            ..Default::default()
        };
        let selected = catalogue_query(Some(&catalog), Some(&recipes), &query);
        assert_eq!(
            (
                selected.total_entries,
                selected.matching(),
                selected.page_count,
                selected.query.page
            ),
            (PAGE_SIZE + 2, PAGE_SIZE + 2, 2, 2)
        );
        assert_eq!(
            selected
                .page_rows()
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["/Lotus/Weapons/Test/048", "/Lotus/Weapons/Test/049"]
        );
        assert_eq!(selected.rows[0].id, "/Lotus/Weapons/Test/000");
        assert_eq!(selected.rows[1].id, "/Lotus/Weapons/Test/001");
        query.search = " SAME ".into();
        let selected = catalogue_query(Some(&catalog), Some(&recipes), &query);
        assert_eq!(
            (
                selected.total_entries,
                selected.matching(),
                selected.query.page
            ),
            (PAGE_SIZE + 2, 2, 1)
        );
        query.checklist_group = Some(ChecklistGroup::Secondary);
        query.search.clear();
        let secondary = catalogue_query(Some(&catalog), Some(&recipes), &query);
        assert_eq!((secondary.total_entries, secondary.matching()), (1, 1));
        assert_eq!(secondary.page_rows()[0].id, "/Lotus/Weapons/Test/Pistol");
        query.page = 0;
        assert_eq!(catalogue_query(None, None, &query).query.page, 1);
    }

    #[test]
    fn foundry_all_and_ownership_filter_before_paging() {
        use crate::collection::{
            ChecklistMastery, ChecklistOwnership, CollectionQuery, MasteryFilter, Ownership,
        };
        let catalog = CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Test/Owned","name":"Owned","category":"Primary","type":"Rifle","masterable":true},
            {"uniqueName":"/Lotus/Weapons/Test/Mastered","name":"Mastered","category":"Secondary","type":"Pistol","masterable":true},
            {"uniqueName":"/Lotus/Weapons/Test/Neither","name":"Neither","category":"Melee","type":"Melee","masterable":true}
        ]"#).unwrap();
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/A","resultType":"/Lotus/Weapons/Test/Owned","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/B","resultType":"/Lotus/Weapons/Test/Mastered","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/C","resultType":"/Lotus/Weapons/Test/Neither","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let (snapshot, facts) = InventoryJsonDecoder::default()
            .decode_with_facts(
                br#"{
            "LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Test/Owned","XP":0}],
            "XPInfo":[{"ItemType":"/Lotus/Weapons/Test/Mastered","XP":900000}]
        }"#,
            )
            .unwrap();
        let holdings = MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let mut query = CollectionQuery::default();
        let scan = |query: &CollectionQuery, source| {
            catalogue_query_with_holdings(Some(&catalog), Some(&recipes), query, source)
        };
        let all = scan(&query, Some(&holdings));
        assert_eq!(all.matching(), 3);
        assert_eq!(
            all.rows()
                .iter()
                .find(|r| r.name == "Owned")
                .unwrap()
                .checklist_ownership,
            ChecklistOwnership::Owned
        );
        assert_eq!(
            all.rows()
                .iter()
                .find(|r| r.name == "Mastered")
                .unwrap()
                .checklist_mastery,
            ChecklistMastery::Mastered
        );
        query.ownership = Ownership::Owned;
        assert_eq!(scan(&query, Some(&holdings)).matching(), 1);
        query.ownership = Ownership::All;
        query.mastery = MasteryFilter::Mastered;
        assert_eq!(scan(&query, Some(&holdings)).matching(), 1);
        query.ownership = Ownership::Owned;
        assert_eq!(scan(&query, Some(&holdings)).matching(), 2);
        assert_eq!(scan(&query, None).matching(), 0);
    }

    #[test]
    fn foundry_companions_include_exported_parts_and_incubator_supplies() {
        use crate::collection::{ChecklistGroup, CollectionQuery};
        let items = serde_json::json!([
            {"uniqueName":"/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit", "name":"Carrier", "type":"Sentinel", "category":"Sentinels", "masterable":true},
            {"uniqueName":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo", "name":"Lambeo Moa", "type":"Pets", "category":"Pets"},
            {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA", "name":"Adra Mutagen", "type":"Pet Parts", "category":"Pets"},
            {"uniqueName":"/Lotus/Types/Game/KubrowPet/EggHatcher", "name":"Incubator Power Core", "type":"Pet Resource", "category":"Misc"},
            {"uniqueName":"/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/NoRecipe", "name":"No Recipe", "type":"Pets", "category":"Pets"},
            {"uniqueName":"/Lotus/Weapons/Test/CompanionGun", "name":"Companion Gun", "type":"Companion Weapon", "category":"Primary", "masterable":true}
        ]);
        let results = [
            "/Lotus/Types/Sentinels/SentinelPowersuits/CarrierPowerSuit",
            "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo",
            "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA",
            "/Lotus/Types/Game/KubrowPet/EggHatcher",
            "/Lotus/Weapons/Test/CompanionGun",
        ];
        let recipes: Vec<_> = results.iter().enumerate().map(|(i, result)| serde_json::json!({"uniqueName":format!("/Lotus/Recipes/{i}"), "resultType":result, "num":1, "consumeOnUse":true, "buildPrice":100, "buildTime":60, "ingredients":[{"ItemType":"/Lotus/Items/Resource", "ItemCount":2, "ProductCategory":"MiscItems"}]})).collect();
        let catalog = CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap();
        let recipes = CraftCatalog::from_export(
            &serde_json::to_vec(&serde_json::json!({"ExportRecipes":recipes})).unwrap(),
        )
        .unwrap();
        let mut query = CollectionQuery {
            checklist_group: Some(ChecklistGroup::Companions),
            ..Default::default()
        };
        let selected = catalogue_query(Some(&catalog), Some(&recipes), &query);
        assert_eq!(selected.total_entries, 4);
        assert_eq!(
            selected
                .rows()
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            [
                "Adra Mutagen",
                "Carrier",
                "Incubator Power Core",
                "Lambeo Moa"
            ]
        );
        let branch = Projector::new(&recipes, Some(&catalog), None).summary(results[0]);
        assert_eq!(branch[0].ingredients[0].item.held, None);
        assert_eq!(branch[0].ingredients[0].item.pending, None);
        query.search = "lambeo".into();
        assert_eq!(
            catalogue_query(Some(&catalog), Some(&recipes), &query).matching(),
            1
        );
        query.search.clear();
        query.checklist_group = Some(ChecklistGroup::OtherWeapons);
        assert_eq!(
            catalogue_query(Some(&catalog), Some(&recipes), &query).total_entries,
            1
        );
    }

    #[test]
    fn foundry_vehicles_include_craftable_parts_and_inventory_evidence() {
        use crate::collection::{
            ChecklistGroup, ChecklistOwnership, CollectionQuery, MasteryFilter, Ownership,
        };
        const DECK: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardInfestedB/HoverboardInfestedBDeck";
        const ENGINE: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/HoverboardCorpusAEngine";
        const MISSING: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardCorpusA/NoRecipe";
        let catalog = CatalogIndex::from_wfcd_json(&serde_json::to_vec(&serde_json::json!([
            {"uniqueName":DECK,"name":"Feverspine","type":"K-Drive Component","category":"Misc","masterable":true},
            {"uniqueName":ENGINE,"name":"Arc Twelve","type":"K-Drive Component","category":"Misc","masterable":false},
            {"uniqueName":MISSING,"name":"Missing","type":"K-Drive Component","category":"Misc","masterable":false}
        ])).unwrap()).unwrap();
        let recipes = CraftCatalog::from_export(&serde_json::to_vec(&serde_json::json!({"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/DeckBP","resultType":DECK,"num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[{"ItemType":"/Lotus/Items/Resource","ItemCount":2,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Recipes/EngineBP","resultType":ENGINE,"num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,"ingredients":[]}
        ]})).unwrap()).unwrap();
        let (snapshot, facts) = InventoryJsonDecoder::default().decode_with_facts(&serde_json::to_vec(&serde_json::json!({
            "LastInventorySync":1,"MiscItems":[{"ItemType":ENGINE,"ItemCount":1},{"ItemType":"/Lotus/Items/Resource","ItemCount":5}],
            "Recipes":[{"ItemType":"/Lotus/Recipes/DeckBP","ItemCount":1}],"PendingRecipes":[]
        })).unwrap()).unwrap();
        let holdings = MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let mut query = CollectionQuery {
            checklist_group: Some(ChecklistGroup::Vehicles),
            page: 99,
            ..Default::default()
        };
        let selected =
            catalogue_query_with_holdings(Some(&catalog), Some(&recipes), &query, Some(&holdings));
        assert_eq!((selected.total_entries, selected.matching()), (2, 2));
        assert_eq!(
            selected.rows()[0].checklist_ownership,
            ChecklistOwnership::Owned
        );
        assert_eq!(selected.rows()[0].id, ENGINE);
        assert!(
            selected
                .rows()
                .iter()
                .all(|row| row.checklist_group == ChecklistGroup::Vehicles)
        );
        query.search = " FEVERSPINE ".into();
        let selected =
            catalogue_query_with_holdings(Some(&catalog), Some(&recipes), &query, Some(&holdings));
        assert_eq!(
            (
                selected.matching(),
                selected.query().page,
                selected.page_rows()[0].id.as_str()
            ),
            (1, 1, DECK)
        );
        let branch = Projector::new(&recipes, Some(&catalog), Some(&holdings)).summary(DECK);
        assert_eq!(branch[0].blueprint.held, Some(1));
        assert_eq!(
            (
                branch[0].ingredients[0].item.required,
                branch[0].ingredients[0].item.held
            ),
            (2, Some(5))
        );
        query.search.clear();
        query.ownership = Ownership::Owned;
        let owned =
            catalogue_query_with_holdings(Some(&catalog), Some(&recipes), &query, Some(&holdings));
        assert_eq!(owned.matching(), 1);
        assert_eq!(owned.rows()[0].id, ENGINE);
        query.ownership = Ownership::All;
        query.mastery = MasteryFilter::Mastered;
        assert_eq!(
            catalogue_query_with_holdings(Some(&catalog), Some(&recipes), &query, Some(&holdings))
                .matching(),
            0
        );
    }

    #[test]
    fn nested_component_names_are_exact_unambiguous_and_do_not_replace_blueprint_titles() {
        let catalog = CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Test/Rifle","name":"Fixture Rifle","type":"Rifle","category":"Primary","masterable":true,"components":[
                {"uniqueName":"/Lotus/Items/DuviriRifleBarrel","name":"Aeolak Barrel"},
                {"uniqueName":"/Lotus/Items/UncertainPart","name":"First Label"},
                {"uniqueName":"/Lotus/Items/InvalidPart","name":""},
                {"uniqueName":"/Lotus/Recipes/FixtureBP","name":"Blueprint"}]},
            {"uniqueName":"/Lotus/Weapons/Test/Other","name":"Other Rifle","type":"Rifle","category":"Primary","masterable":true,"components":[
                {"uniqueName":"/Lotus/Items/UncertainPart","name":"Second Label"}]}
        ]"#).unwrap();
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FixtureBP","resultType":"/Lotus/Weapons/Test/Rifle","num":1,"consumeOnUse":true,"buildPrice":10,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Items/DuviriRifleBarrel","ItemCount":2,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/UncertainPart","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/InvalidPart","ItemCount":1,"ProductCategory":"MiscItems"}]}
        ]}"#).unwrap();
        let projected =
            Projector::new(&recipes, Some(&catalog), None).tree("/Lotus/Weapons/Test/Rifle");
        assert_eq!(projected[0].blueprint.name, "Fixture Rifle Blueprint");
        let ingredient = |path: &str| {
            &projected[0]
                .ingredients
                .iter()
                .find(|row| row.item.path == path)
                .unwrap()
                .item
        };
        let barrel = ingredient("/Lotus/Items/DuviriRifleBarrel");
        assert_eq!(barrel.name, "Aeolak Barrel");
        assert_eq!(barrel.required, 2);
        assert!(barrel.held.is_none());
        assert_eq!(
            ingredient("/Lotus/Items/UncertainPart").name,
            "Uncertain Part"
        );
        assert_eq!(ingredient("/Lotus/Items/InvalidPart").name, "Invalid Part");
    }

    #[test]
    fn nested_recipes_keep_pending_distinct_and_guard_cycles() {
        let recipes = recipes();
        let held = holdings(false);
        let projector = Projector::new(&recipes, None, Some(&held));
        let root = projector.tree("/Lotus/Frame/Test");
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].blueprint.held, Some(2));
        let chassis = root[0]
            .ingredients
            .iter()
            .find(|i| i.item.path == "/Lotus/Recipes/Chassis")
            .unwrap();
        assert_eq!(chassis.item.held, Some(0));
        assert_eq!(chassis.item.pending, Some(1));
        assert_eq!(chassis.recipes.len(), 2);
        assert!(chassis.recipes[0].reusable);
        assert!(chassis.recipes[0].ingredients[0].incomplete);
        let built = &chassis.recipes[1];
        assert_eq!(built.blueprint.held, Some(1));
        assert_eq!(built.ingredients[0].item.required, 25);
        assert_eq!(built.ingredients[0].item.held, Some(50));
        let material = root[0]
            .ingredients
            .iter()
            .find(|i| i.item.path == "/Lotus/Items/Resource")
            .unwrap();
        assert_eq!(material.item.required, 100);
        assert_eq!(material.item.held, Some(50));
        assert!(material.item.held_complete);
    }

    #[test]
    fn partial_and_no_live_evidence_do_not_create_known_absence() {
        let recipes = recipes();
        let held = holdings(true);
        let partial = Projector::new(&recipes, None, Some(&held)).summary("/Lotus/Frame/Test");
        let material = partial[0]
            .ingredients
            .iter()
            .find(|i| i.item.path == "/Lotus/Items/Resource")
            .unwrap();
        assert_eq!(material.item.held, Some(50));
        assert!(!material.item.held_complete);
        let public = Projector::new(&recipes, None, None).summary("/Lotus/Frame/Test");
        assert!(public[0].ingredients.iter().all(|i| i.item.held.is_none()));
        assert!(public[0].blueprint.held.is_none());
    }

    #[test]
    fn component_blueprints_are_observed_separately_from_built_parts() {
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FrameBP","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Recipes/AshHelmetComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Recipes/AtlasHelmetComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Recipes/BansheeSystemsComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Recipes/MissingComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Recipes/NoRecipeComponent","ItemCount":1,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Recipes/AshHelmetBlueprint","resultType":"/Lotus/Recipes/AshHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/AlternativeAshHelmetBlueprint","resultType":"/Lotus/Recipes/AshHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/AtlasHelmetBlueprint","resultType":"/Lotus/Recipes/AtlasHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/BansheeSystemsBlueprint","resultType":"/Lotus/Recipes/BansheeSystemsComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/MissingBlueprint","resultType":"/Lotus/Recipes/MissingComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let make_holdings = |json: serde_json::Value| {
            let (snapshot, facts) = InventoryJsonDecoder::default()
                .decode_with_facts(json.to_string().as_bytes())
                .unwrap();
            MasteryHelperHoldings {
                rows: snapshot
                    .entries()
                    .iter()
                    .map(CollectionRow::from)
                    .collect::<Vec<_>>()
                    .into(),
                facts: Arc::new(facts),
            }
        };
        let base = serde_json::json!({"LastInventorySync":1,
            "MiscItems":[{"ItemType":"/Lotus/Recipes/AtlasHelmetComponent","ItemCount":1}],
            "Recipes":[{"ItemType":"/Lotus/Recipes/AshHelmetBlueprint","ItemCount":3},
                       {"ItemType":"/Lotus/Recipes/AlternativeAshHelmetBlueprint","ItemCount":1},
                       {"ItemType":"/Lotus/Recipes/BansheeSystemsBlueprint","ItemCount":2},
                       {"ItemType":"/Lotus/Recipes/AtlasHelmetBlueprint","ItemCount":1}],
            "PendingRecipes":[{"ItemType":"/Lotus/Recipes/AshHelmetBlueprint","ItemCount":1}]
        });
        let holdings = make_holdings(base.clone());
        for tree in [false, true] {
            let projector = Projector::new(&recipes, None, Some(&holdings));
            let root = if tree {
                projector.tree("/Lotus/Frame/Test")
            } else {
                projector.summary("/Lotus/Frame/Test")
            };
            let node = |name: &str| {
                root[0]
                    .ingredients
                    .iter()
                    .find(|n| n.item.path.ends_with(name))
                    .unwrap()
            };
            assert_eq!(
                (
                    node("AshHelmetComponent").item.held,
                    node("AshHelmetComponent").blueprint_held
                ),
                (Some(0), Some(3))
            );
            assert_eq!(
                (
                    node("AtlasHelmetComponent").item.held,
                    node("AtlasHelmetComponent").blueprint_held
                ),
                (Some(1), Some(1))
            );
            assert_eq!(
                (
                    node("BansheeSystemsComponent").item.held,
                    node("BansheeSystemsComponent").blueprint_held
                ),
                (Some(0), Some(2))
            );
            assert_eq!(
                (
                    node("MissingComponent").item.held,
                    node("MissingComponent").blueprint_held
                ),
                (Some(0), None)
            );
            assert_eq!(node("NoRecipeComponent").blueprint_held, None);
        }
        let mut incomplete = base.clone();
        incomplete.as_object_mut().unwrap().remove("MiscItems");
        incomplete.as_object_mut().unwrap().remove("PendingRecipes");
        let holdings = make_holdings(incomplete);
        let root = Projector::new(&recipes, None, Some(&holdings)).summary("/Lotus/Frame/Test");
        let ash = root[0]
            .ingredients
            .iter()
            .find(|n| n.item.path.ends_with("AshHelmetComponent"))
            .unwrap();
        assert_eq!(ash.item.held, None);
        assert_eq!(
            ash.blueprint_held, None,
            "unverified pending builds prevent claiming blueprint ownership"
        );
        let mut partial_recipes = base;
        partial_recipes["Recipes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"ItemType":null}));
        let holdings = make_holdings(partial_recipes);
        let root = Projector::new(&recipes, None, Some(&holdings)).summary("/Lotus/Frame/Test");
        let ash = root[0]
            .ingredients
            .iter()
            .find(|n| n.item.path.ends_with("AshHelmetComponent"))
            .unwrap();
        assert_eq!(
            ash.blueprint_held,
            Some(3),
            "valid observed blueprint remains a lower bound with complete pending evidence"
        );
        assert!(!ash.blueprint_held_complete);
    }

    #[test]
    fn legacy_snapshot_recognizes_absent_misc_components_only_when_readable() {
        const FRAME: &str = "/Lotus/Powersuits/Ninja/Ninja";
        const ASH: &str = "/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent";
        const BLUEPRINT: &str = "/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint";
        const PRESENT: &str = "/Lotus/Items/PresentPart";
        const ABSENT: &str = "/Lotus/Items/AbsentPart";
        const ZERO_ROW: &str = "/Lotus/Items/ZeroRow";
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FrameBP","resultType":"/Lotus/Powersuits/Ninja/Ninja","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/PresentPart","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/AbsentPart","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/ZeroRow","ItemCount":1,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint","resultType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let json = serde_json::json!({"LastInventorySync":1,
            "MiscItems":[{"ItemType":PRESENT,"ItemCount":2}],
            "Recipes":[{"ItemType":BLUEPRINT,"ItemCount":1}],
            "PendingRecipes":[]
        });
        let (snapshot, facts) = InventoryJsonDecoder::default()
            .decode_with_facts(json.to_string().as_bytes())
            .unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&facts.encode_snapshot().unwrap()).unwrap();
        saved.as_object_mut().unwrap().remove("foundry");
        saved["coverage"]["weapon_parts"] = false.into();
        saved["coverage"]["weapon_blueprints"] = false.into();
        let mut rows: Vec<CollectionRow> =
            snapshot.entries().iter().map(CollectionRow::from).collect();
        assert!(rows.iter().any(|row| row.catalog_path() == BLUEPRINT
            && row.quantity == 1
            && row.category == Some(crate::collection::Category::Blueprint)));
        assert!(!rows.iter().any(|row| row.catalog_path() == ASH));
        rows.push(CollectionRow {
            id: ZERO_ROW.into(),
            quantity: 0,
            ..CollectionRow::default()
        });
        let make_holdings = |saved: &serde_json::Value| MasteryHelperHoldings {
            rows: rows.clone().into(),
            facts: Arc::new(
                MasteryFacts::decode_snapshot(&serde_json::to_vec(saved).unwrap()).unwrap(),
            ),
        };
        let held = make_holdings(&saved);
        let projector = Projector::new(&recipes, None, Some(&held));
        for branches in [projector.summary(FRAME), projector.tree(FRAME)] {
            let item = |path: &str| {
                branches[0]
                    .ingredients
                    .iter()
                    .find(|node| node.item.path == path)
                    .unwrap()
            };
            assert_eq!(
                (item(ASH).item.held, item(ASH).item.held_complete),
                (Some(0), false)
            );
            assert_eq!(
                (item(ASH).blueprint_held, item(ASH).blueprint_held_complete),
                (Some(1), false)
            );
            assert_eq!(
                (item(PRESENT).item.held, item(PRESENT).item.held_complete),
                (Some(2), false)
            );
            assert_eq!(
                (item(ABSENT).item.held, item(ABSENT).item.held_complete),
                (Some(0), false)
            );
            assert_eq!(
                (item(ZERO_ROW).item.held, item(ZERO_ROW).item.held_complete),
                (None, false)
            );
        }
        // This malformed stack is discarded from normalized rows despite the MiscItems list
        // remaining readable. The legacy snapshot cannot tell it from a genuinely absent row.
        let mut overflow = json.clone();
        overflow["MiscItems"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"ItemType":ASH,"ItemCount":4294967296_u64}));
        let (overflow_snapshot, overflow_facts) = InventoryJsonDecoder::default()
            .decode_with_facts(overflow.to_string().as_bytes())
            .unwrap();
        assert!(overflow_facts.misc_items_readable());
        assert!(!overflow_facts.misc_stacks_complete());
        assert!(
            !overflow_snapshot
                .entries()
                .iter()
                .any(|entry| entry.item.id.as_str() == ASH)
        );
        let overflow_rows: Arc<[_]> = overflow_snapshot
            .entries()
            .iter()
            .map(CollectionRow::from)
            .collect::<Vec<_>>()
            .into();
        let modern = MasteryHelperHoldings {
            rows: overflow_rows.clone(),
            facts: Arc::new(overflow_facts.clone()),
        };
        let ash_count = |branches: Vec<CraftBranch>| {
            let item = &branches[0]
                .ingredients
                .iter()
                .find(|node| node.item.path == ASH)
                .unwrap()
                .item;
            (item.held, item.held_complete)
        };
        assert_eq!(
            ash_count(Projector::new(&recipes, None, Some(&modern)).summary(FRAME)),
            (None, false)
        );
        let mut legacy_overflow: serde_json::Value =
            serde_json::from_slice(&overflow_facts.encode_snapshot().unwrap()).unwrap();
        legacy_overflow.as_object_mut().unwrap().remove("foundry");
        let legacy_overflow = MasteryHelperHoldings {
            rows: overflow_rows,
            facts: Arc::new(
                MasteryFacts::decode_snapshot(&serde_json::to_vec(&legacy_overflow).unwrap())
                    .unwrap(),
            ),
        };
        let projector = Projector::new(&recipes, None, Some(&legacy_overflow));
        for branches in [projector.summary(FRAME), projector.tree(FRAME)] {
            assert_eq!(ash_count(branches), (Some(0), false));
        }
        let mut complete_legacy: serde_json::Value =
            serde_json::from_slice(&facts.encode_snapshot().unwrap()).unwrap();
        complete_legacy.as_object_mut().unwrap().remove("foundry");
        let complete = make_holdings(&complete_legacy);
        assert_eq!(
            ash_count(Projector::new(&recipes, None, Some(&complete)).summary(FRAME)),
            (Some(0), true)
        );
        saved["coverage"]["misc"] = false.into();
        let held = make_holdings(&saved);
        let branches = Projector::new(&recipes, None, Some(&held)).summary(FRAME);
        assert_eq!(
            branches[0]
                .ingredients
                .iter()
                .find(|node| node.item.path == ASH)
                .unwrap()
                .item
                .held,
            None
        );
        assert_eq!(
            Projector::new(&recipes, None, None).summary(FRAME)[0].ingredients[0]
                .item
                .held,
            None
        );
        saved["coverage"]["pending"] = false.into();
        let held = make_holdings(&saved);
        let branches = Projector::new(&recipes, None, Some(&held)).summary(FRAME);
        assert_eq!(
            branches[0]
                .ingredients
                .iter()
                .find(|node| node.item.path == ASH)
                .unwrap()
                .blueprint_held,
            None
        );
    }

    #[test]
    fn foundry_counts_follow_the_identified_path_and_source_section_across_saved_facts() {
        const PART: &str = "/Lotus/Recipes/PrimeChassisComponent";
        const ABSENT: &str = "/Lotus/Recipes/PrimeSystemsComponent";
        const PART_BP: &str = "/Lotus/Recipes/PrimeChassisBlueprint";
        const ABSENT_BP: &str = "/Lotus/Recipes/PrimeSystemsBlueprint";
        const PISTOL: &str = "/Lotus/Weapons/PrimePistol";
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FrameBlueprint","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Recipes/PrimeChassisComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Recipes/PrimeSystemsComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Weapons/PrimePistol","ItemCount":1,"ProductCategory":"Pistols"}]},
            {"uniqueName":"/Lotus/Recipes/PrimeChassisBlueprint","resultType":"/Lotus/Recipes/PrimeChassisComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/PrimeSystemsBlueprint","resultType":"/Lotus/Recipes/PrimeSystemsComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let base = serde_json::json!({"LastInventorySync":1,
            "Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}],
            "MiscItems":[{"ItemType":PART,"ItemCount":2}, {"ItemType":PART_BP,"ItemCount":8},
                {"ItemType":"/Lotus/Items/Unrelated","ItemCount":"invalid"}],
            "Pistols":[{"ItemType":"/Lotus/Weapons/Other","ItemCount":"invalid"}],
            "Recipes":[{"ItemType":"/Lotus/Recipes/FrameBlueprint","ItemCount":1},
                {"ItemType":PART_BP,"ItemCount":3}, {"ItemType":"/Lotus/Recipes/Other","ItemCount":"invalid"}],
            "PendingRecipes":[{"ItemType":PART_BP,"ItemCount":1},
                {"ItemType":"/Lotus/Recipes/Other","ItemCount":"invalid"}]
        });
        let make_holdings = |json: &serde_json::Value, saved: bool| {
            let (snapshot, facts) = InventoryJsonDecoder::default()
                .decode_with_facts(json.to_string().as_bytes())
                .unwrap();
            let facts = if saved {
                MasteryFacts::decode_snapshot(&facts.encode_snapshot().unwrap()).unwrap()
            } else {
                facts
            };
            MasteryHelperHoldings {
                rows: snapshot
                    .entries()
                    .iter()
                    .map(CollectionRow::from)
                    .collect::<Vec<_>>()
                    .into(),
                facts: Arc::new(facts),
            }
        };
        for saved in [false, true] {
            let held = make_holdings(&base, saved);
            assert!(!held.facts.misc_stacks_complete());
            assert!(!held.facts.blueprint_stacks_complete());
            assert!(!held.facts.pending_complete());
            let projector = Projector::new(&recipes, None, Some(&held));
            for branches in [
                projector.summary("/Lotus/Frame/Test"),
                projector.tree("/Lotus/Frame/Test"),
            ] {
                let item = |path: &str| {
                    branches[0]
                        .ingredients
                        .iter()
                        .find(|node| node.item.path == path)
                        .unwrap()
                };
                assert_eq!(
                    (item(PART).item.held, item(PART).item.held_complete),
                    (Some(2), true)
                );
                assert_eq!(
                    (
                        item(PART).blueprint_held,
                        item(PART).blueprint_held_complete
                    ),
                    (Some(2), true)
                );
                assert_eq!(
                    (item(PART).item.pending, item(PART).item.pending_complete),
                    (Some(1), true)
                );
                assert_eq!(
                    (item(ABSENT).item.held, item(ABSENT).item.held_complete),
                    (Some(0), true)
                );
                assert_eq!(
                    (item(PISTOL).item.held, item(PISTOL).item.held_complete),
                    (Some(0), true)
                );
                if let Some(branch) = item(ABSENT).recipes.first() {
                    assert_eq!(
                        (branch.blueprint.held, branch.blueprint.held_complete),
                        (Some(0), true)
                    );
                    assert_eq!(branch.blueprint.path, ABSENT_BP);
                }
            }
        }
        let mut unknown = base.clone();
        unknown["MiscItems"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"ItemType":null}));
        unknown["PendingRecipes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"ItemType":null}));
        let held = make_holdings(&unknown, false);
        let branches = Projector::new(&recipes, None, Some(&held)).tree("/Lotus/Frame/Test");
        let part = branches[0]
            .ingredients
            .iter()
            .find(|node| node.item.path == PART)
            .unwrap();
        let absent = branches[0]
            .ingredients
            .iter()
            .find(|node| node.item.path == ABSENT)
            .unwrap();
        assert_eq!((part.item.held, part.item.held_complete), (Some(2), false));
        assert_eq!(part.blueprint_held, None);
        assert_eq!(absent.item.held, None);
        assert_eq!(
            (
                absent.recipes[0].blueprint.held,
                absent.recipes[0].blueprint.held_complete
            ),
            (Some(0), true)
        );

        let mut contradictory = base.clone();
        contradictory["PendingRecipes"][0]["ItemCount"] = 4.into();
        let held = make_holdings(&contradictory, false);
        let branches = Projector::new(&recipes, None, Some(&held)).tree("/Lotus/Frame/Test");
        let part = branches[0]
            .ingredients
            .iter()
            .find(|node| node.item.path == PART)
            .unwrap();
        assert_eq!(part.blueprint_held, None);
        assert_eq!(part.recipes[0].blueprint.held, None);

        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("MiscItems");
        missing.as_object_mut().unwrap().remove("Recipes");
        let held = make_holdings(&missing, true);
        let branches = Projector::new(&recipes, None, Some(&held)).tree("/Lotus/Frame/Test");
        let absent = branches[0]
            .ingredients
            .iter()
            .find(|node| node.item.path == ABSENT)
            .unwrap();
        assert_eq!(absent.item.held, None);
        assert_eq!(absent.recipes[0].blueprint.held, None);
    }
}
