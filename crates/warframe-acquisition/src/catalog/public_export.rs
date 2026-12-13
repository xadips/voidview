use serde::Deserialize;
use warframe_domain::Category;

use super::{
    CatalogError, CatalogIndex, CatalogMetadata, Incidental, catalog_max_rank, valid_unique_name,
    validated_name,
};

#[derive(Deserialize)]
struct Export<T> {
    #[serde(rename = "ExportWarframes")]
    frames: Option<T>,
    #[serde(rename = "ExportWeapons")]
    weapons: Option<T>,
    #[serde(rename = "ExportResources")]
    resources: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    unique_name: String,
    name: String,
    #[serde(default)]
    codex_secret: bool,
    #[serde(default)]
    product_category: String,
    #[serde(default)]
    prime_selling_price: Option<u32>,
    #[serde(default)]
    exclude_from_codex: bool,
}

impl CatalogIndex {
    /// Fill missing artwork from the official manifest using exact item identities.
    pub fn merge_public_artwork(&mut self, bytes: &[u8]) -> Result<(), CatalogError> {
        #[derive(Deserialize)]
        struct Manifest {
            #[serde(rename = "Manifest")]
            rows: Vec<Texture>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Texture {
            unique_name: String,
            texture_location: Option<String>,
        }
        let manifest: Manifest =
            serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)?;
        let mut images = std::collections::BTreeMap::new();
        for row in manifest.rows {
            if !valid_unique_name(&row.unique_name) {
                continue;
            }
            let Some(name) = row
                .texture_location
                .as_deref()
                .and_then(warframe_domain::official_image_name)
            else {
                continue;
            };
            super::merge_unique(&mut images, &row.unique_name, Some(name));
        }
        for item in self.items.values_mut() {
            if item
                .image_name
                .as_ref()
                .is_some_and(|name| name.starts_with("deimg-"))
            {
                item.image_name = None;
            }
        }
        self.public_art.clear();
        for (path, image) in images {
            let Some(image) = image else {
                continue;
            };
            if let Some(item) = self.items.get_mut(&path)
                && item.image_name.is_none()
                && !self.component_art.get(&path).is_some_and(Option::is_some)
            {
                item.image_name = Some(image.clone());
            }
            self.public_art.insert(path, image);
        }
        Ok(())
    }

    /// Add current public-export entries missing from the item catalogue.
    pub fn merge_public_exports(
        &mut self,
        frames: &[u8],
        weapons: &[u8],
        resources: &[u8],
    ) -> Result<(), CatalogError> {
        fn parse(bytes: &[u8]) -> Result<Export<Vec<Item>>, CatalogError> {
            serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)
        }
        let frames = parse(frames)?.frames.ok_or(CatalogError::InvalidJson)?;
        let weapons = parse(weapons)?.weapons.ok_or(CatalogError::InvalidJson)?;
        let resources = parse(resources)?
            .resources
            .ok_or(CatalogError::InvalidJson)?;
        if frames.is_empty() || weapons.is_empty() || resources.is_empty() {
            return Err(CatalogError::InvalidMetadata);
        }
        let mut additions = Vec::new();
        let mut names = Vec::new();
        for (items, source) in [
            (frames, "frames"),
            (weapons, "weapons"),
            (resources, "resources"),
        ] {
            for item in items {
                if (source != "resources" && (item.codex_secret || item.exclude_from_codex))
                    || item.name.trim().is_empty()
                    || !valid_unique_name(&item.unique_name)
                    || super::checklist::is_khora_companion(&item.unique_name)
                {
                    continue;
                }
                let (category, item_type, group) = match (source, item.product_category.as_str()) {
                    ("frames", "Suits") => (Category::Frame, "Warframe", "Warframes"),
                    ("frames", "SpaceSuits") => (Category::Frame, "Archwing", "Warframes"),
                    ("frames", "MechSuits") => (Category::Frame, "Necramech", "Warframes"),
                    ("weapons", "LongGuns") => (Category::Weapon, "", "Primary"),
                    ("weapons", "Pistols") => (Category::Weapon, "", "Secondary"),
                    ("weapons", "Melee") => (Category::Weapon, "", "Melee"),
                    ("weapons", "SpaceGuns") => (Category::Weapon, "Arch-Gun", "Arch-Gun"),
                    ("weapons", "SpaceMelee") => (Category::Weapon, "Arch-Melee", "Arch-Melee"),
                    ("weapons", "SentinelWeapons") => {
                        (Category::Weapon, "Companion Weapon", "Primary")
                    }
                    ("resources", _) => (Category::Resource, "Resource", "Resources"),
                    _ => continue,
                };
                if self.items.contains_key(&item.unique_name) {
                    continue;
                }
                let name = validated_name(&item.name)?;
                if source == "resources" {
                    names.push((item.unique_name, name, item.prime_selling_price));
                    continue;
                }
                let item = super::WfcdItem {
                    unique_name: item.unique_name,
                    name,
                    item_type: item_type.into(),
                    category: group.into(),
                    masterable: category != Category::Resource,
                    components: Vec::new(),
                    image_name: None,
                    wikia_url: None,
                    rewards: None,
                    ducats: None,
                    fusion_limit: None,
                    compat_name: None,
                };
                additions.push((item, category));
            }
        }
        for (path, name, ducats) in names {
            if let Some(ducats) = ducats.filter(|value| *value > 0) {
                self.public_component_ducats.insert(path.clone(), ducats);
            }
            self.component_names.entry(path).or_insert(Some(name));
        }
        for (item, category) in additions {
            if self.items.contains_key(&item.unique_name) {
                continue;
            }
            self.index_weapon_section(&item, Some(category));
            self.index_equipment_group(&item, Some(category));
            let metadata = CatalogMetadata {
                name: item.name.clone(),
                category: Some(category),
                masterable: item.masterable,
                inventory_suit: item.item_type == "Warframe",
                mastery_vehicle: matches!(item.item_type.as_str(), "Archwing" | "Necramech"),
                max_rank: catalog_max_rank(&item.name),
                fusion_limit: None,
                image_name: None,
                ducats: 0,
                item_type: Incidental(item.item_type.clone()),
                compat_name: Incidental(None),
            };
            self.insert(&item.unique_name, metadata, false)?;
            self.classified_paths.insert(item.unique_name.clone());
        }
        self.hide_zaw_aliases();
        Ok(())
    }
}

impl CatalogIndex {
    pub fn recipe_is_synthetic(&self, parent: &str) -> bool {
        self.public_recipe_parents.contains(parent)
    }

    pub fn recipe_component_alias(&self, parent: &str, component: &str) -> Option<&str> {
        let (_, slot) = self.part_parent(component)?;
        let position = self
            .recipes
            .get(parent)?
            .components
            .iter()
            .position(|candidate| candidate.path == slot.path)?;
        self.part_parents
            .iter()
            .find_map(|(alias, (owner, index))| {
                (owner == parent && *index == position && alias != component)
                    .then_some(alias.as_str())
            })
    }

    /// Supply Prime component identities from the official crafting recipes when WFCD has not
    /// published that equipment yet. Ambiguous alternate recipes are left unresolved.
    pub fn merge_craft_recipes(&mut self, crafts: &crate::CraftCatalog) {
        for path in std::mem::take(&mut self.public_recipe_parents) {
            self.recipes.remove(&path);
            self.part_parents.retain(|_, (parent, _)| parent != &path);
        }
        for path in std::mem::take(&mut self.public_recipe_items) {
            self.items.remove(&path);
        }
        let parents: Vec<_> = self
            .classified_items()
            .filter(|(_, item)| item.masterable() && item.name().ends_with(" Prime"))
            .map(|(path, item)| (path.to_owned(), item.name().to_owned()))
            .collect();
        let mut ambiguous_aliases = std::collections::BTreeSet::new();
        for (path, name) in parents {
            if self.helper_recipe(&path).is_some() {
                continue;
            }
            let [craft] = crafts.recipes(&path) else {
                continue;
            };
            let mut slots = vec![super::RecipeComponent {
                path: craft.blueprint.clone(),
                name: "Blueprint".into(),
                image_name: None,
                per_build: 1,
                tradable: false,
                kind: super::ComponentKind::Blueprint,
            }];
            for ingredient in &craft.ingredients {
                let Some(part_name) = self.component_name(&ingredient.path) else {
                    continue;
                };
                if !part_name.starts_with(&format!("{name} ")) {
                    continue;
                }
                slots.push(super::RecipeComponent {
                    path: ingredient.path.clone(),
                    name: part_name.to_owned(),
                    image_name: None,
                    per_build: ingredient.count,
                    tradable: false,
                    kind: super::ComponentKind::Part,
                });
            }
            if slots.len() == 1 {
                continue;
            }
            for (position, slot) in slots.iter().enumerate() {
                self.part_parents
                    .entry(slot.path.clone())
                    .or_insert_with(|| (path.clone(), position));
                let reward_path = match crafts.recipes(&slot.path) {
                    [recipe] if slot.kind == super::ComponentKind::Part => recipe.blueprint.clone(),
                    [] => slot.path.clone(),
                    _ => continue,
                };
                if ambiguous_aliases.contains(&reward_path) {
                    continue;
                }
                if let Some((parent, _)) = self.part_parents.get(&reward_path)
                    && parent != &path
                {
                    if self.public_recipe_parents.contains(parent) {
                        self.part_parents.remove(&reward_path);
                        if self.public_recipe_items.remove(&reward_path) {
                            self.items.remove(&reward_path);
                        }
                        ambiguous_aliases.insert(reward_path);
                    }
                    continue;
                }
                self.part_parents
                    .entry(reward_path.clone())
                    .or_insert_with(|| (path.clone(), position));
                let reward_name = if slot.kind == super::ComponentKind::Blueprint {
                    format!("{name} Blueprint")
                } else if reward_path != slot.path {
                    format!("{} Blueprint", slot.name)
                } else {
                    slot.name.clone()
                };
                if !self.items.contains_key(&reward_path) {
                    let metadata = CatalogMetadata {
                        name: reward_name,
                        category: Some(Category::PrimePart),
                        masterable: false,
                        inventory_suit: false,
                        mastery_vehicle: false,
                        max_rank: 0,
                        fusion_limit: None,
                        image_name: None,
                        ducats: if slot.kind == super::ComponentKind::Blueprint {
                            craft.prime_selling_price.unwrap_or(0)
                        } else {
                            self.public_component_ducats
                                .get(&slot.path)
                                .copied()
                                .unwrap_or(0)
                        },
                        item_type: Incidental(String::new()),
                        compat_name: Incidental(None),
                    };
                    if self.insert(&reward_path, metadata, true).is_ok() {
                        self.public_recipe_items.insert(reward_path);
                    }
                }
            }
            self.public_recipe_parents.insert(path.clone());
            self.recipes.insert(
                path.clone(),
                super::Recipe {
                    parent: path,
                    parent_name: name,
                    components: slots,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAMES: &[u8] = br#"{"ExportWarframes":[
      {"uniqueName":"/Lotus/Powersuits/Example","name":"Example","productCategory":"Suits"},
      {"uniqueName":"/Lotus/Powersuits/Hidden","name":"Hidden","productCategory":"Suits","codexSecret":true}]}"#;
    const WEAPONS: &[u8] = br#"{"ExportWeapons":[
      {"uniqueName":"/Lotus/Weapons/Shotgun","name":"New Shotgun","productCategory":"LongGuns"},
      {"uniqueName":"/Lotus/Weapons/Exalted","name":"Exalted","productCategory":"SpecialItems"}]}"#;
    const RESOURCES: &[u8] = br#"{"ExportResources":[
      {"uniqueName":"/Lotus/Recipes/ExampleComponent","name":"Example Neuroptics","excludeFromCodex":true},
      {"uniqueName":"/Lotus/Items/Card","name":"Card"}]}"#;

    #[test]
    fn official_artwork_uses_exact_ids_and_preserves_wfcd() {
        let mut catalog = CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Powersuits/Existing","name":"Existing","type":"Warframe","category":"Warframes","masterable":true,"imageName":"Existing.png"}]"#).unwrap();
        catalog
            .merge_public_exports(FRAMES, WEAPONS, RESOURCES)
            .unwrap();
        catalog.merge_public_artwork(br#"{"Manifest":[
            {"uniqueName":"/Lotus/Powersuits/Existing","textureLocation":"/Lotus/Icons/Existing.png!00_a"},
            {"uniqueName":"/Lotus/Powersuits/New","textureLocation":"/Lotus/Icons/New.png!00_a"},
            {"uniqueName":"/Lotus/Types/Recipes/Part","textureLocation":"/Lotus/Icons/Part.png!00_a"},
            {"uniqueName":"/Lotus/Types/Recipes/Bad","textureLocation":"/Lotus/../Bad.png!00_a"}
        ]}"#).unwrap();
        assert_eq!(
            catalog.artwork_name("/Lotus/Powersuits/Existing"),
            Some("Existing.png")
        );
        assert!(
            catalog
                .artwork_name("/Lotus/Powersuits/New")
                .unwrap()
                .starts_with("deimg-")
        );
        assert!(
            catalog
                .artwork_name("/Lotus/Types/Recipes/Part")
                .unwrap()
                .starts_with("deimg-")
        );
        assert!(catalog.artwork_name("/Lotus/Types/Recipes/Bad").is_none());
        assert_eq!(catalog.component_artwork_names().count(), 0);
        catalog.merge_public_artwork(br#"{"Manifest":[
            {"uniqueName":"/Lotus/Powersuits/New","textureLocation":"/Lotus/Icons/New.png!00_new"},
            {"uniqueName":"/Lotus/Types/Recipes/Part","textureLocation":"/Lotus/Icons/Part.png!00_new"}
        ]}"#).unwrap();
        for path in ["/Lotus/Powersuits/New", "/Lotus/Types/Recipes/Part"] {
            assert!(
                warframe_domain::artwork_url(catalog.artwork_name(path).unwrap())
                    .ends_with("!00_new")
            );
        }
    }

    #[test]
    fn adds_missing_equipment_and_resolves_parts_without_promoting_resources() {
        let mut index = CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Weapons/Shotgun","name":"WFCD Shotgun","category":"Primary","masterable":true}
        ]"#).unwrap();
        index
            .merge_public_exports(FRAMES, WEAPONS, RESOURCES)
            .unwrap();
        assert_eq!(
            index.resolve("/Lotus/Weapons/Shotgun").unwrap().name(),
            "WFCD Shotgun"
        );
        assert!(
            index
                .resolve("/Lotus/Powersuits/Example")
                .unwrap()
                .masterable()
        );
        assert!(index.resolve("/Lotus/Powersuits/Hidden").is_none());
        assert!(index.resolve("/Lotus/Weapons/Exalted").is_none());
        assert_eq!(
            index.component_name("/Lotus/Recipes/ExampleComponent"),
            Some("Example Neuroptics")
        );
        assert!(index.resolve("/Lotus/Items/Card").is_none());
        assert!(
            !index
                .classified_items()
                .any(|(path, _)| path == "/Lotus/Items/Card")
        );
    }

    #[test]
    fn projects_new_prime_recipe_and_component_blueprint_alias() {
        let mut index = CatalogIndex::default();
        let frames = br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/ExamplePrime","name":"Example Prime","productCategory":"Suits"}]}"#;
        let resources = br#"{"ExportResources":[{"uniqueName":"/Lotus/Recipes/ExampleHelmetComponent","name":"Example Prime Neuroptics","primeSellingPrice":100}]}"#;
        index
            .merge_public_exports(frames, WEAPONS, resources)
            .unwrap();
        let crafts = crate::CraftCatalog::from_export(br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/ExampleBlueprint","resultType":"/Lotus/Powersuits/ExamplePrime","num":1,"primeSellingPrice":15,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Recipes/ExampleHelmetComponent","ItemCount":1}]},{"uniqueName":"/Lotus/Recipes/UnusualBlueprint","resultType":"/Lotus/Recipes/ExampleHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}]}"#).unwrap();
        let mut conflict = index.clone();
        conflict.part_parents.insert(
            "/Lotus/Recipes/UnusualBlueprint".into(),
            ("/Lotus/Powersuits/OtherPrime".into(), 0),
        );
        conflict.merge_craft_recipes(&crafts);
        assert_eq!(
            conflict
                .part_parents
                .get("/Lotus/Recipes/UnusualBlueprint")
                .unwrap()
                .0,
            "/Lotus/Powersuits/OtherPrime"
        );
        assert!(
            conflict
                .resolve("/Lotus/Recipes/UnusualBlueprint")
                .is_none()
        );
        index.merge_craft_recipes(&crafts);
        assert_eq!(
            index.ducat_table().get("/Lotus/Recipes/ExampleBlueprint"),
            Some(15)
        );
        assert_eq!(
            index.ducat_table().get("/Lotus/Recipes/UnusualBlueprint"),
            Some(100)
        );
        let (_, slot) = index
            .part_parent("/Lotus/Recipes/UnusualBlueprint")
            .unwrap();
        assert_eq!(slot.path, "/Lotus/Recipes/ExampleHelmetComponent");
        assert_eq!(
            index
                .resolve("/Lotus/Recipes/UnusualBlueprint")
                .unwrap()
                .name(),
            "Example Prime Neuroptics Blueprint"
        );
        let changed = crate::CraftCatalog::from_export(br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/ExampleNewBlueprint","resultType":"/Lotus/Powersuits/ExamplePrime","num":1,"primeSellingPrice":15,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Recipes/ExampleHelmetComponent","ItemCount":2}]},{"uniqueName":"/Lotus/Recipes/UnusualBlueprint","resultType":"/Lotus/Recipes/ExampleHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}]}"#).unwrap();
        index.merge_craft_recipes(&changed);
        assert!(
            index
                .part_parent("/Lotus/Recipes/ExampleBlueprint")
                .is_none()
        );
        assert!(index.resolve("/Lotus/Recipes/ExampleBlueprint").is_none());
        assert_eq!(
            index
                .part_parent("/Lotus/Recipes/UnusualBlueprint")
                .unwrap()
                .1
                .per_build,
            2
        );
    }

    #[test]
    fn rejects_incomplete_exports_without_partially_updating_the_index() {
        let mut index = CatalogIndex::default();
        assert!(
            index
                .merge_public_exports(FRAMES, WEAPONS, br#"{"ExportResources":[]}"#)
                .is_err()
        );
        assert!(index.resolve("/Lotus/Powersuits/Example").is_none());
    }
}
