#[path = "catalog_relics.rs"]
mod catalog_relics;

mod artwork;
mod checklist;
mod companion;
mod equipment;
mod public_export;
mod reward;
mod validation;
mod wiki;
mod zaw;

pub use checklist::ChecklistClassification;
pub use equipment::{EquipmentGroup, PrimaryWeaponSubtype};
pub use zaw::canonical_zaw_strike;

use companion::Incidental;
use validation::{validated_image_name, validated_name};

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use warframe_domain::{
    CatalogItem, Category, DomainError, InventoryEntry, ItemId, is_catalog_path,
};

use crate::catalog_inventory::{
    InventoryWeaponPartSection, InventoryWeaponSection, weapon_part_section, weapon_section,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogMetadata {
    name: String,
    category: Option<Category>,
    masterable: bool,
    inventory_suit: bool,
    mastery_vehicle: bool,
    max_rank: u32,
    fusion_limit: Option<u32>,
    image_name: Option<String>,
    ducats: u32,
    /// The catalogue's own `type`, for the few decisions that need it (`"Companion Mod"`).
    item_type: Incidental<String>,
    /// The companion a mod is for, as the catalogue spells it (`"Sentinel"`, `"Helios"`).
    compat_name: Incidental<Option<String>>,
}

impl CatalogMetadata {
    fn from_wfcd(item: &WfcdItem, category: Option<Category>) -> Result<Self, CatalogError> {
        Ok(Self {
            name: validated_name(&item.name)?,
            category,
            masterable: item.masterable && category.is_some_and(is_equipment),
            inventory_suit: item.item_type.eq_ignore_ascii_case("Warframe")
                && category == Some(Category::Frame)
                && item.unique_name.starts_with("/Lotus/Powersuits/"),
            mastery_vehicle: category == Some(Category::Frame)
                && (item.item_type.eq_ignore_ascii_case("Archwing")
                    || item.item_type.eq_ignore_ascii_case("Necramech")),
            max_rank: catalog_max_rank(&item.name),
            fusion_limit: believable_fusion_limit(item.fusion_limit),
            image_name: validated_image_name(item.image_name.as_deref())?,
            ducats: item.ducats.unwrap_or(0),
            item_type: Incidental(item.item_type.clone()),
            compat_name: Incidental(
                item.compat_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
            ),
        })
    }

    /// A companion mod that only fits one specific companion model, such as Charm for the Smeeta
    /// Kavat or Investigator for Helios. Family-wide precepts and ordinary mods are not.
    pub fn companion_native_precept(&self) -> bool {
        companion::is_native_precept(&self.item_type.0, self.compat_name.0.as_deref())
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn category(&self) -> Option<Category> {
        self.category
    }

    pub const fn masterable(&self) -> bool {
        self.masterable
    }

    /// Whether this is an ordinary Warframe recorded in the inventory Suits section.
    pub const fn inventory_suit(&self) -> bool {
        self.inventory_suit
    }

    /// Whether a frame-classified item is an Archwing or Necramech for presentation.
    pub const fn mastery_vehicle(&self) -> bool {
        self.mastery_vehicle
    }

    pub const fn max_rank(&self) -> u32 {
        self.max_rank
    }

    /// The highest rank a mod or arcane of this kind can be fused to, where the catalogue publishes
    /// a believable one. Unrelated to `max_rank`, which is the level cap equipment earns mastery
    /// against.
    pub const fn fusion_limit(&self) -> Option<u32> {
        self.fusion_limit
    }

    pub fn image_name(&self) -> Option<&str> {
        self.image_name.as_deref()
    }

    pub const fn ducats(&self) -> u32 {
        self.ducats
    }
}

/// Record `value` for `key`. A second, different value leaves the entry `None`: the catalogue
/// disagrees with itself, so nothing is known.
fn merge_unique<T: PartialEq>(map: &mut BTreeMap<String, Option<T>>, key: &str, value: Option<T>) {
    map.entry(key.to_owned())
        .and_modify(|previous| {
            if *previous != value {
                *previous = None;
            }
        })
        .or_insert(value);
}

#[derive(Debug, Error, Eq, PartialEq)]
pub enum CatalogError {
    #[error("catalog JSON was invalid")]
    InvalidJson,
    #[error("catalog contained invalid or conflicting metadata")]
    InvalidMetadata,
}

#[derive(Clone, Debug, Default)]
pub struct CatalogIndex {
    items: BTreeMap<String, CatalogMetadata>,
    component_art: BTreeMap<String, Option<String>>,
    public_art: BTreeMap<String, String>,
    component_names: BTreeMap<String, Option<String>>,
    public_component_ducats: BTreeMap<String, u32>,
    component_wiki_owners: BTreeMap<String, Option<String>>,
    item_wiki_urls: BTreeMap<String, Option<String>>,
    inventory_weapon_sections: BTreeMap<String, Option<InventoryWeaponSection>>,
    inventory_weapon_part_sections: BTreeMap<String, Option<InventoryWeaponPartSection>>,
    primary_weapon_subtypes: BTreeMap<String, Option<PrimaryWeaponSubtype>>,
    equipment_groups: BTreeMap<String, Option<EquipmentGroup>>,
    checklist_classifications: BTreeMap<String, Option<ChecklistClassification>>,
    checklist_upgrade_mods: BTreeMap<String, bool>,
    /// Real WFCD item and component paths, excluding synthetic inventory aliases.
    classified_paths: BTreeSet<String>,
    recipes: BTreeMap<String, Recipe>,
    public_recipe_parents: BTreeSet<String>,
    public_recipe_items: BTreeSet<String>,
    /// Ordinary equipment projections used only by the mastery helper.
    helper_recipes: BTreeMap<String, Recipe>,
    /// Exact market names for ordinary tradable weapon slots. Conflicting parents are unknown.
    helper_component_market_names: BTreeMap<String, Option<(String, String)>>,
    part_parents: BTreeMap<String, (String, usize)>,
    consumers: BTreeMap<String, Vec<(String, u32)>>,
    /// Reward tables from the moving item catalogue, keyed by exact refinement path.
    relic_tables: BTreeMap<String, Vec<crate::RelicDropTable>>,
    relic_reward_paths: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RewardCatalogEntry {
    pub name: String,
    pub ducats: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DucatTable {
    entries: BTreeMap<String, u32>,
}

impl DucatTable {
    pub fn get(&self, catalog_path: &str) -> Option<u32> {
        self.entries.get(catalog_path).copied()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recipe {
    pub parent: String,
    pub parent_name: String,
    /// Blueprint, parts, then whole-item ingredients in foundry order.
    pub components: Vec<RecipeComponent>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecipeComponent {
    pub path: String,
    pub name: String,
    pub image_name: Option<String>,
    pub per_build: u32,
    pub tradable: bool,
    pub kind: ComponentKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentKind {
    Blueprint,
    Part,
    Ingredient,
}

/// Foundry component order. Unknown parts sort last by name.
const COMPONENT_ORDER: &[&str] = &[
    "Blueprint",
    "Neuroptics",
    "Cerebrum",
    "Chassis",
    "Carapace",
    "Systems",
    "Harness",
    "Wings",
    "Barrel",
    "Receiver",
    "Stock",
    "Grip",
    "Upper Limb",
    "Lower Limb",
    "String",
    "Blade",
    "Blades",
    "Head",
    "Handle",
    "Hilt",
    "Guard",
    "Disc",
    "Chain",
    "Gauntlet",
    "Boot",
    "Ornament",
    "Pouch",
    "Stars",
    "Link",
];

pub use warframe_domain::reward_name_matches;
pub(crate) use warframe_domain::without_quantity;

/// Match the held spelling without treating its blueprint as the built item.
pub fn holding_matches_reward(held_name: &str, reward_name: &str) -> bool {
    held_name == reward_name || without_quantity(reward_name) == Some(held_name)
}

impl CatalogIndex {
    pub fn from_wfcd_json(bytes: &[u8]) -> Result<Self, CatalogError> {
        let raw = serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)?;
        Self::from_items(raw)
    }

    pub(crate) fn from_items(raw: Vec<WfcdItem>) -> Result<Self, CatalogError> {
        let mut index = Self::default();

        for item in &raw {
            // Ignore star-chart records, which are not inventory paths.
            if !valid_unique_name(&item.unique_name) {
                continue;
            }
            index.index_relic_item(item);
            let category = classify_item(item);
            index.index_weapon_section(item, category);
            index.index_equipment_group(item, category);
            if category == Some(Category::Weapon) && item.category.eq_ignore_ascii_case("primary") {
                // DE groups launchers and snipers under rifle Riven dispositions:
                // https://www.warframe.com/en/patch-notes/pc/44-1-3
                let subtype = match item.item_type.to_ascii_lowercase().as_str() {
                    "rifle" | "launcher" | "sniper" => Some(PrimaryWeaponSubtype::Rifle),
                    "shotgun" => Some(PrimaryWeaponSubtype::Shotgun),
                    "bow" => Some(PrimaryWeaponSubtype::Bow),
                    _ => None,
                };
                if let Some(subtype) = subtype {
                    merge_unique(
                        &mut index.primary_weapon_subtypes,
                        &item.unique_name,
                        Some(subtype),
                    );
                }
            }
            index.insert(
                &item.unique_name,
                CatalogMetadata::from_wfcd(item, category)?,
                false,
            )?;
            if category.is_some() {
                index.classified_paths.insert(item.unique_name.clone());
            }
        }

        index.index_checklist(&raw);
        index.hide_zaw_aliases();
        index.index_component_art(&raw);

        for parent in &raw {
            if !is_prime_parent(&parent.name) {
                continue;
            }
            // Frame components are sold and labeled as blueprints, unlike weapon parts.
            let frame = classify_item(parent) == Some(Category::Frame);
            for component in &parent.components {
                if !component.tradable
                    || (component.ducats.is_none() && component.prime_selling_price.is_none())
                {
                    continue;
                }
                if classify_item(parent) == Some(Category::Weapon) {
                    index.index_weapon_part_section(component);
                }
                let component_name = validated_name(&component.name)?;
                let parent_name = validated_name(&parent.name)?;
                let name = if component_name.contains("Prime") {
                    component_name
                } else if frame && !component_name.ends_with("Blueprint") {
                    let component_name = format!("{parent_name} {component_name}");
                    if component.unique_name.ends_with("Component") {
                        component_name
                    } else {
                        format!("{component_name} Blueprint")
                    }
                } else {
                    format!("{parent_name} {component_name}")
                };
                let metadata = CatalogMetadata {
                    name,
                    category: Some(Category::PrimePart),
                    masterable: false,
                    inventory_suit: false,
                    mastery_vehicle: false,
                    max_rank: 0,
                    fusion_limit: None,
                    image_name: validated_image_name(component.image_name.as_deref())?,
                    ducats: component.ducats.unwrap_or(0),
                    item_type: Incidental(String::new()),
                    compat_name: Incidental(None),
                };
                index.insert(&component.unique_name, metadata.clone(), true)?;
                index.classified_paths.insert(component.unique_name.clone());

                // Inventory stores a part's recipe as `…Blueprint`; WFCD lists the `…Component`.
                // The paths spell Neuroptics as Helmet and an Archwing's Harness as Chassis.
                for (component_suffix, recipe_suffix) in [
                    ("ChassisComponent", "ChassisBlueprint"),
                    ("SystemsComponent", "SystemsBlueprint"),
                    ("HelmetComponent", "HelmetBlueprint"),
                    ("WingsComponent", "WingsBlueprint"),
                ] {
                    if let Some(stem) = component.unique_name.strip_suffix(component_suffix) {
                        let mut recipe = metadata.clone();
                        if !recipe.name.ends_with(" Blueprint") {
                            recipe.name.push_str(" Blueprint");
                        }
                        index.insert(&format!("{stem}{recipe_suffix}"), recipe, true)?;
                        break;
                    }
                }
            }
            index.index_recipe(parent)?;
        }
        for parent in &raw {
            if !is_prime_parent(&parent.name)
                && index
                    .items
                    .get(&parent.unique_name)
                    .is_some_and(CatalogMetadata::masterable)
            {
                index.index_helper_recipe(parent);
            }
        }
        index.index_component_wiki_owners(&raw);
        Ok(index)
    }

    fn index_weapon_section(&mut self, item: &WfcdItem, category: Option<Category>) {
        if category != Some(Category::Weapon)
            && !item.item_type.eq_ignore_ascii_case("Companion Weapon")
        {
            return;
        }
        let section = weapon_section(
            &item.unique_name,
            &item.category,
            &item.item_type,
            item.masterable,
        );
        merge_unique(
            &mut self.inventory_weapon_sections,
            &item.unique_name,
            section,
        );
    }

    fn index_weapon_part_section(&mut self, component: &WfcdComponent) {
        let section = weapon_part_section(&component.unique_name, &component.name);
        merge_unique(
            &mut self.inventory_weapon_part_sections,
            &component.unique_name,
            section,
        );
    }

    /// Ordinary recipes stay separate from Prime reward and selling indexes.
    fn index_helper_recipe(&mut self, parent: &WfcdItem) {
        let mut slots = BTreeMap::<String, RecipeComponent>::new();
        let mut observed_components = Vec::new();
        let is_weapon = classify_item(parent) == Some(Category::Weapon);
        let Ok(parent_name) = validated_name(&parent.name) else {
            return;
        };
        for component in &parent.components {
            if !valid_unique_name(&component.unique_name) {
                continue;
            }
            let kind = if component.name == "Blueprint"
                && component.unique_name.starts_with("/Lotus/Types/Recipes/")
            {
                ComponentKind::Blueprint
            } else if self
                .items
                .get(&component.unique_name)
                .is_some_and(CatalogMetadata::masterable)
            {
                ComponentKind::Ingredient
            } else if (is_weapon
                && weapon_part_section(&component.unique_name, &component.name)
                    == Some(InventoryWeaponPartSection::Built))
                || (component.unique_name.starts_with("/Lotus/Types/Recipes/")
                    && (component.unique_name.ends_with("Component")
                        || component.unique_name.ends_with("Blueprint")))
            {
                ComponentKind::Part
            } else {
                continue;
            };
            // Drop the optional projection if any tracked name is invalid.
            let Ok(name) = validated_name(&component.name) else {
                return;
            };
            observed_components.push((component, kind, name.clone()));
            let count = component.item_count.unwrap_or(1).max(1);
            slots
                .entry(component.unique_name.clone())
                .and_modify(|slot| slot.per_build = slot.per_build.saturating_add(count))
                .or_insert(RecipeComponent {
                    path: component.unique_name.clone(),
                    name,
                    image_name: validated_image_name(component.image_name.as_deref())
                        .unwrap_or_default(),
                    per_build: count,
                    tradable: component.tradable,
                    kind,
                });
        }
        if !slots
            .values()
            .any(|slot| slot.kind == ComponentKind::Blueprint)
        {
            return;
        }
        if is_weapon {
            for (component, kind, name) in observed_components {
                let section = weapon_part_section(&component.unique_name, &component.name);
                if section.is_none() {
                    continue;
                }
                self.index_weapon_part_section(component);
                if matches!(
                    (kind, section),
                    (
                        ComponentKind::Blueprint,
                        Some(InventoryWeaponPartSection::Blueprint)
                    ) | (ComponentKind::Part, Some(InventoryWeaponPartSection::Built))
                ) {
                    let evidence = component.tradable.then(|| {
                        let market_name = if name.starts_with(&format!("{parent_name} ")) {
                            name
                        } else {
                            format!("{parent_name} {name}")
                        };
                        (parent.unique_name.clone(), market_name)
                    });
                    merge_unique(
                        &mut self.helper_component_market_names,
                        &component.unique_name,
                        evidence,
                    );
                }
            }
        }
        self.helper_recipes.insert(
            parent.unique_name.clone(),
            Recipe {
                parent: parent.unique_name.clone(),
                parent_name,
                components: slots.into_values().collect(),
            },
        );
    }

    fn index_recipe(&mut self, parent: &WfcdItem) -> Result<(), CatalogError> {
        let mut grouped: BTreeMap<&str, (u32, &WfcdComponent)> = BTreeMap::new();
        for component in &parent.components {
            grouped
                .entry(component.unique_name.as_str())
                .and_modify(|(count, _)| {
                    *count = count.saturating_add(component.item_count.unwrap_or(1));
                })
                .or_insert((component.item_count.unwrap_or(1), component));
        }
        let mut slots = Vec::with_capacity(grouped.len());
        for (path, (per_build, first)) in &grouped {
            let name = validated_name(&first.name)?;
            let kind = if name == "Blueprint" {
                ComponentKind::Blueprint
            } else if self
                .items
                .get(*path)
                .is_some_and(CatalogMetadata::masterable)
            {
                ComponentKind::Ingredient
            } else if first.tradable
                && (first.ducats.is_some() || first.prime_selling_price.is_some())
            {
                ComponentKind::Part
            } else {
                continue;
            };
            slots.push(RecipeComponent {
                path: (*path).to_owned(),
                name,
                image_name: first.image_name.clone(),
                per_build: (*per_build).max(1),
                tradable: first.tradable,
                kind,
            });
        }
        slots.sort_by(|a, b| {
            (
                a.kind == ComponentKind::Ingredient,
                component_order(&a.name),
                &a.name,
            )
                .cmp(&(
                    b.kind == ComponentKind::Ingredient,
                    component_order(&b.name),
                    &b.name,
                ))
        });
        if !slots
            .iter()
            .any(|slot| slot.kind != ComponentKind::Ingredient)
        {
            return Ok(());
        }
        let parent_path = parent.unique_name.clone();
        for (slot_index, slot) in slots.iter().enumerate() {
            match slot.kind {
                ComponentKind::Blueprint | ComponentKind::Part => {
                    self.part_parents
                        .insert(slot.path.clone(), (parent_path.clone(), slot_index));
                    // Relics drop blueprints; map both component spellings to one slot.
                    if let Some(stem) = slot.path.strip_suffix("Component") {
                        self.part_parents.insert(
                            format!("{stem}Blueprint"),
                            (parent_path.clone(), slot_index),
                        );
                    }
                }
                ComponentKind::Ingredient => {
                    self.consumers
                        .entry(slot.path.clone())
                        .or_default()
                        .push((parent_path.clone(), slot.per_build));
                }
            }
        }
        let recipe = Recipe {
            parent: parent_path.clone(),
            parent_name: validated_name(&parent.name)?,
            components: slots,
        };
        self.recipes.insert(parent_path, recipe);
        Ok(())
    }

    pub fn classified_items(&self) -> impl Iterator<Item = (&str, &CatalogMetadata)> {
        self.classified_paths.iter().filter_map(|path| {
            self.items
                .get(path)
                .filter(|item| item.category.is_some())
                .map(|item| (path.as_str(), item))
        })
    }

    /// The unambiguous inventory section for a supported, complete weapon.
    pub fn inventory_weapon_section(&self, path: &str) -> Option<InventoryWeaponSection> {
        self.inventory_weapon_sections.get(path).copied().flatten()
    }

    pub fn inventory_weapon_part_section(&self, path: &str) -> Option<InventoryWeaponPartSection> {
        self.inventory_weapon_part_sections
            .get(path)
            .copied()
            .flatten()
    }

    /// A primary weapon subtype, only when WFCD's value is unambiguous.
    pub fn primary_weapon_subtype(&self, path: &str) -> Option<PrimaryWeaponSubtype> {
        self.primary_weapon_subtypes.get(path).copied().flatten()
    }

    pub fn reward_entries(&self) -> Vec<RewardCatalogEntry> {
        self.items
            .values()
            .filter(|metadata| {
                metadata.category == Some(Category::PrimePart) || metadata.name == "Forma Blueprint"
            })
            .map(|metadata| RewardCatalogEntry {
                name: metadata.name.clone(),
                ducats: metadata.ducats,
            })
            .collect()
    }

    pub fn recipe(&self, parent: &str) -> Option<&Recipe> {
        self.recipes.get(parent)
    }

    /// The helper's recipe for masterable equipment. Ordinary projections do not change
    /// the Prime reward and selling indexes; None means the catalogue did not establish a link.
    pub fn helper_recipe(&self, parent: &str) -> Option<&Recipe> {
        self.recipes
            .get(parent)
            .or_else(|| self.helper_recipes.get(parent))
    }

    /// Public recipes in deterministic parent-path order.
    pub fn recipes(&self) -> impl Iterator<Item = &Recipe> {
        self.recipes.values()
    }

    /// The recipe a tradable part or blueprint fills, and its slot there. A part's `…Blueprint`
    /// sibling gets the same slot: relics drop the blueprint, and the player may hold either.
    pub fn part_parent(&self, part: &str) -> Option<(&Recipe, &RecipeComponent)> {
        let (parent, slot_index) = self.part_parents.get(part)?;
        let recipe = self.recipes.get(parent)?;
        recipe
            .components
            .get(*slot_index)
            .map(|slot| (recipe, slot))
    }

    /// Recipes that consume an item whole and the number of copies required.
    pub fn consumers_of(&self, item: &str) -> &[(String, u32)] {
        self.consumers.get(item).map_or(&[], Vec::as_slice)
    }

    /// Ducat join table. Zero means no ducats; absence means the item is unknown.
    pub fn ducat_table(&self) -> DucatTable {
        DucatTable {
            entries: self
                .items
                .iter()
                .filter(|(_, metadata)| metadata.ducats > 0)
                .map(|(path, metadata)| (path.clone(), metadata.ducats))
                .collect(),
        }
    }

    pub fn unowned_masterables<'a>(
        &self,
        held: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<InventoryEntry>, DomainError> {
        let held: BTreeSet<&str> = held.into_iter().collect();
        self.items
            .iter()
            // Filter first to reduce held-set lookups.
            .filter_map(|(path, metadata)| {
                let category = metadata.category.filter(|_| metadata.masterable)?;
                Some((path, metadata, category))
            })
            .filter(|(path, _, _)| !held.contains(path.as_str()))
            .map(|(path, metadata, category)| {
                let item = CatalogItem::new(ItemId::new(path.as_str())?, &metadata.name, category)?;
                let item = match &metadata.image_name {
                    Some(image_name) => item.with_image_name(image_name)?,
                    None => item,
                };
                Ok(InventoryEntry::new(item, 0))
            })
            .collect()
    }

    fn insert(
        &mut self,
        unique_name: &str,
        metadata: CatalogMetadata,
        richer_component_context: bool,
    ) -> Result<(), CatalogError> {
        if !valid_unique_name(unique_name) {
            return Err(CatalogError::InvalidMetadata);
        }
        match self.items.entry(unique_name.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert(metadata);
            }
            Entry::Occupied(entry) if entry.get() == &metadata => {}
            Entry::Occupied(mut entry)
                if richer_component_context
                    && entry.get().category != Some(Category::PrimePart) =>
            {
                entry.insert(metadata);
            }
            Entry::Occupied(_) => return Err(CatalogError::InvalidMetadata),
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WfcdItem {
    unique_name: String,
    name: String,
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    item_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    category: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    masterable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    components: Vec<WfcdComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_name: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    wikia_url: Option<String>,
    // Ignore unexpected reward shapes for unrelated items without losing the catalogue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rewards: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ducats: Option<u32>,
    /// The mod's own rank ceiling. Not `masterable` equipment's level cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fusion_limit: Option<u32>,
    /// Which companion a `Companion Mod` is made for.
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    compat_name: Option<String>,
}

fn optional_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().map(str::to_owned))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct WfcdComponent {
    unique_name: String,
    name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    tradable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ducats: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prime_selling_price: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_name: Option<String>,
    /// Copies consumed per build, summed by path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item_count: Option<u32>,
}

fn classify_item(item: &WfcdItem) -> Option<Category> {
    // This entry is the Helminth ability, not equipment.
    if item.unique_name == "/Lotus/Powersuits/PowersuitAbilities/Helminth"
        || checklist::is_khora_companion(&item.unique_name)
    {
        return None;
    }
    let category = item.category.to_ascii_lowercase();
    let item_type = item.item_type.to_ascii_lowercase();
    let path = item.unique_name.as_str();
    // Classify mods before path-based equipment.
    if category == "mods" {
        Some(Category::Mod)
    } else if category == "arcanes" {
        Some(Category::Arcane)
    } else if item_type == "companion weapon" {
        Some(Category::Weapon)
    } else if item_type == "k-drive component" {
        Some(Category::Vehicle)
    } else if category.contains("warframe")
        || matches!(item_type.as_str(), "warframe" | "archwing" | "necramech")
    {
        Some(Category::Frame)
    } else if category.contains("companion")
        || category == "pets"
        || matches!(
            item_type.as_str(),
            "sentinel" | "kubrow" | "kavat" | "moa" | "pets"
        )
        || path.contains("/Types/Game/CatbrowPet/")
        || path.contains("/Types/Friendly/Catbrow")
        || path.contains("/Types/Friendly/Pets/")
    {
        Some(Category::Companion)
    } else if matches!(
        category.as_str(),
        "primary" | "secondary" | "melee" | "archwing" | "arch-gun" | "arch-melee"
    ) || matches!(
        item_type.as_str(),
        "rifle"
            | "shotgun"
            | "bow"
            | "pistol"
            | "melee"
            | "archgun"
            | "archmelee"
            | "arch-gun"
            | "arch-melee"
            | "kitgun component"
            | "zaw component"
    ) {
        Some(Category::Weapon)
    } else if category.contains("relic") || item_type == "relic" {
        Some(Category::Relic)
    } else if category.contains("resource") || item_type == "resource" {
        Some(Category::Resource)
    } else if category.contains("blueprint") || item_type == "blueprint" {
        Some(Category::Blueprint)
    } else {
        None
    }
}

fn is_equipment(category: Category) -> bool {
    matches!(
        category,
        Category::Frame | Category::Weapon | Category::Companion | Category::Vehicle
    )
}

const HIGHEST_REAL_FUSION_LIMIT: u32 = 10;

/// Return plausible fusion limits; catalog placeholders may contain non-rank values.
fn believable_fusion_limit(published: Option<u32>) -> Option<u32> {
    published.filter(|limit| *limit <= HIGHEST_REAL_FUSION_LIMIT)
}

fn catalog_max_rank(name: &str) -> u32 {
    if name == "Paracesis"
        || matches!(name, "Voidrig" | "Bonewidow" | "Dual Coda Torxica")
        || name.starts_with("Kuva ")
        || name.starts_with("Tenet ")
        || name.starts_with("Coda ")
    {
        40
    } else {
        30
    }
}

fn component_order(name: &str) -> usize {
    COMPONENT_ORDER
        .iter()
        .position(|known| *known == name)
        .unwrap_or(COMPONENT_ORDER.len())
}

fn is_prime_parent(name: &str) -> bool {
    name.ends_with(" Prime") || name.contains(" Prime ")
}

fn valid_unique_name(path: &str) -> bool {
    is_catalog_path(path, 512) && !path.ends_with('/')
}
