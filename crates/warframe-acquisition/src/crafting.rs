//! Validated crafting recipes from Digital Extremes' public export.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::CatalogError;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CraftIngredient {
    pub path: String,
    pub count: u32,
    pub category: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CraftRecipe {
    pub blueprint: String,
    pub result: String,
    pub output: u32,
    pub prime_selling_price: Option<u32>,
    pub consumes_blueprint: bool,
    pub always_available: bool,
    pub ingredients: Vec<CraftIngredient>,
    /// Some recipes have hidden inputs that cannot be accounted for from their public list.
    pub has_secret_ingredients: bool,
    pub credits: u32,
    pub duration_seconds: u32,
}

/// All recipes for a result are retained so alternate blueprints remain distinct.
#[derive(Clone, Debug, Default)]
pub struct CraftCatalog {
    recipes: BTreeMap<String, Vec<CraftRecipe>>,
}

#[derive(Deserialize)]
struct Export {
    #[serde(rename = "ExportRecipes")]
    recipes: Vec<ExportRecipe>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportRecipe {
    unique_name: String,
    result_type: String,
    num: u32,
    #[serde(default)]
    prime_selling_price: Option<u32>,
    consume_on_use: bool,
    #[serde(default)]
    always_available: bool,
    ingredients: Vec<ExportIngredient>,
    #[serde(default)]
    secret_ingredients: Vec<serde_json::Value>,
    build_price: u32,
    build_time: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExportIngredient {
    item_type: String,
    item_count: u32,
    product_category: Option<String>,
}

fn valid_path(path: &str) -> bool {
    warframe_domain::is_catalog_path(path, 1024)
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-'))
        && !path.contains("//")
}

impl CraftCatalog {
    pub fn from_export(bytes: &[u8]) -> Result<Self, CatalogError> {
        let export: Export =
            serde_json::from_slice(bytes).map_err(|_| CatalogError::InvalidJson)?;
        if export.recipes.is_empty() {
            return Err(CatalogError::InvalidMetadata);
        }
        let mut recipes = BTreeMap::<String, Vec<CraftRecipe>>::new();
        let mut blueprints = BTreeSet::new();
        for raw in export.recipes {
            if !valid_path(&raw.unique_name)
                || !valid_path(&raw.result_type)
                || raw.num == 0
                || !blueprints.insert(raw.unique_name.clone())
            {
                return Err(CatalogError::InvalidMetadata);
            }
            let mut ingredients = BTreeMap::<String, CraftIngredient>::new();
            for item in raw.ingredients {
                if !valid_path(&item.item_type) || item.item_count == 0 {
                    return Err(CatalogError::InvalidMetadata);
                }
                if let Some(existing) = ingredients.get_mut(&item.item_type) {
                    existing.count = existing
                        .count
                        .checked_add(item.item_count)
                        .ok_or(CatalogError::InvalidMetadata)?;
                    if existing.category != item.product_category {
                        existing.category = None;
                    }
                } else {
                    ingredients.insert(
                        item.item_type.clone(),
                        CraftIngredient {
                            path: item.item_type,
                            count: item.item_count,
                            category: item.product_category,
                        },
                    );
                }
            }
            let recipe = CraftRecipe {
                blueprint: raw.unique_name,
                result: raw.result_type.clone(),
                output: raw.num,
                prime_selling_price: raw.prime_selling_price,
                consumes_blueprint: raw.consume_on_use,
                always_available: raw.always_available,
                ingredients: ingredients.into_values().collect(),
                has_secret_ingredients: !raw.secret_ingredients.is_empty(),
                credits: raw.build_price,
                duration_seconds: raw.build_time,
            };
            recipes.entry(raw.result_type).or_default().push(recipe);
        }
        for alternatives in recipes.values_mut() {
            alternatives.sort_by(|a, b| a.blueprint.cmp(&b.blueprint));
        }
        Ok(Self { recipes })
    }

    pub fn recipes(&self, result: &str) -> &[CraftRecipe] {
        self.recipes.get(result).map_or(&[], Vec::as_slice)
    }

    pub fn result_count(&self) -> usize {
        self.recipes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_alternatives_batch_outputs_and_duplicate_ingredients() {
        let source = br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/A","resultType":"/Lotus/Items/A","num":2,"consumeOnUse":true,"buildPrice":20,"buildTime":30,
             "ingredients":[{"ItemType":"/Lotus/Items/B","ItemCount":1,"ProductCategory":"Pistols"},{"ItemType":"/Lotus/Items/B","ItemCount":1,"ProductCategory":"Pistols"}]},
            {"uniqueName":"/Lotus/Recipes/B","resultType":"/Lotus/Items/A","num":1,"consumeOnUse":false,"buildPrice":10,"buildTime":5,"ingredients":[],"secretIngredients":[{}]}
        ]}"#;
        let index = CraftCatalog::from_export(source).unwrap();
        let recipes = index.recipes("/Lotus/Items/A");
        assert_eq!(recipes.len(), 2);
        assert_eq!(recipes[0].output, 2);
        assert_eq!(recipes[0].ingredients[0].count, 2);
        assert!(!recipes[1].consumes_blueprint);
        assert!(recipes[1].has_secret_ingredients);
    }

    #[test]
    fn rejects_missing_bad_and_conflicting_records() {
        assert!(CraftCatalog::from_export(br#"{"ExportRecipes":[]}"#).is_err());
        let bad = br#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/A","resultType":"../bad","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":0,"ingredients":[]}]}"#;
        assert!(CraftCatalog::from_export(bad).is_err());
    }
}
