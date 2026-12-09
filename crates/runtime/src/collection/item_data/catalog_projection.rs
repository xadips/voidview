use std::sync::Arc;

use super::{CatalogIndex, CollectionState, Via};

impl CollectionState {
    pub(super) fn merge_recipe_components(&mut self) {
        if let (Some(catalog), Some(recipes)) = (&self.items.base_catalog, &self.items.recipes) {
            let mut merged = (**catalog).clone();
            merged.merge_craft_recipes(&recipes.index);
            self.items.ducats = Some(Arc::new(merged.ducat_table()));
            self.catalog = Some(Arc::new(merged));
            self.describe();
        }
    }

    /// Holds `index` as the catalogue; `stamp` is when it was fetched, if known.
    pub(in crate::collection) fn install_catalog(
        &mut self,
        index: Arc<CatalogIndex>,
        stamp: Option<u64>,
        via: Via,
        coverage: Option<String>,
    ) {
        self.items.catalog_stamp = stamp;
        self.items.catalog_coverage = coverage;
        self.items.catalog_via = Some(via);
        if self
            .items
            .base_catalog
            .as_ref()
            .is_some_and(|held| Arc::ptr_eq(held, &index))
        {
            return;
        }
        self.items.base_catalog = Some(Arc::clone(&index));
        if let Some(recipes) = &self.items.recipes {
            let mut merged = (*index).clone();
            merged.merge_craft_recipes(&recipes.index);
            self.items.ducats = Some(Arc::new(merged.ducat_table()));
            self.catalog = Some(Arc::new(merged));
        } else {
            self.items.ducats = Some(Arc::new(index.ducat_table()));
            self.catalog = Some(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::CraftCatalogRead;
    use warframe_acquisition::CraftCatalog;

    fn recipe(price: u32) -> CraftCatalogRead {
        let json = format!(
            r#"{{"ExportRecipes":[{{"uniqueName":"/Lotus/Recipes/FutureBlueprint","resultType":"/Lotus/Powersuits/FuturePrime","num":1,"primeSellingPrice":{price},"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{{"ItemType":"/Lotus/Recipes/FuturePart","ItemCount":1}}]}}]}}"#
        );
        CraftCatalogRead {
            index: Arc::new(CraftCatalog::from_export(json.as_bytes()).unwrap()),
            fetched_unix: 1,
            modified_unix: None,
            manifest: String::new(),
        }
    }

    fn catalog() -> Arc<CatalogIndex> {
        let mut catalog = CatalogIndex::default();
        catalog.merge_public_exports(
            br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/FuturePrime","name":"Future Prime","productCategory":"Suits"}]}"#,
            br#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/Test","name":"Test","productCategory":"Melee"}]}"#,
            br#"{"ExportResources":[{"uniqueName":"/Lotus/Recipes/FuturePart","name":"Future Prime Part"}]}"#,
        ).unwrap();
        Arc::new(catalog)
    }

    #[test]
    fn ducats_follow_both_arrival_orders_and_recipe_changes() {
        for recipes_first in [true, false] {
            let mut state = CollectionState::default();
            if recipes_first {
                state.items.recipes = Some(recipe(15));
            }
            state.install_catalog(catalog(), Some(1), Via::Cache, None);
            if !recipes_first {
                state.items.recipes = Some(recipe(15));
                state.merge_recipe_components();
            }
            assert_eq!(
                state
                    .items
                    .ducats
                    .as_ref()
                    .unwrap()
                    .get("/Lotus/Recipes/FutureBlueprint"),
                Some(15)
            );
            state.items.recipes = Some(recipe(45));
            state.merge_recipe_components();
            assert_eq!(
                state
                    .items
                    .ducats
                    .as_ref()
                    .unwrap()
                    .get("/Lotus/Recipes/FutureBlueprint"),
                Some(45)
            );
        }
    }
}
