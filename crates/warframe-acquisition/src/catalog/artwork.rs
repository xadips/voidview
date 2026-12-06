//! Exact-path artwork for catalogue components without inventory classification.

use super::{
    CatalogIndex, CatalogMetadata, WfcdItem, valid_unique_name, validated_image_name,
    validated_name,
};

impl CatalogIndex {
    pub(super) fn index_component_art(&mut self, items: &[WfcdItem]) {
        for parent in items {
            for component in &parent.components {
                if !valid_unique_name(&component.unique_name) {
                    continue;
                }
                if let Ok(name) = validated_name(&component.name)
                    && name != "Blueprint"
                {
                    self.component_names
                        .entry(component.unique_name.clone())
                        .and_modify(|old| {
                            if old.as_deref().is_some_and(|old| old != name) {
                                *old = None;
                            }
                        })
                        .or_insert(Some(name));
                }
                let Ok(Some(image)) = validated_image_name(component.image_name.as_deref()) else {
                    continue;
                };
                self.component_art
                    .entry(component.unique_name.clone())
                    .and_modify(|old| {
                        if old.as_deref().is_some_and(|old| old != image) {
                            *old = None;
                        }
                    })
                    .or_insert(Some(image));
            }
        }
    }

    pub fn component_name(&self, unique_name: &str) -> Option<&str> {
        self.component_names
            .get(unique_name)
            .and_then(Option::as_deref)
    }

    /// Validated artwork names of components with one unambiguous image, for pre-fetching.
    pub fn component_artwork_names(&self) -> impl Iterator<Item = &str> {
        self.component_art.values().filter_map(Option::as_deref)
    }

    pub fn artwork_name(&self, unique_name: &str) -> Option<&str> {
        self.resolve(unique_name)
            .and_then(CatalogMetadata::image_name)
            .or_else(|| {
                self.component_art
                    .get(unique_name)
                    .and_then(Option::as_deref)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_artwork_names_skip_ambiguous_and_unsafe_images() {
        let index = CatalogIndex::from_wfcd_json(
            br#"[
              {"uniqueName":"/Lotus/A","name":"A","type":"Warframe","category":"Warframes","masterable":true,"components":[
                {"uniqueName":"/Lotus/Types/Recipes/AHelmetComponent","name":"Neuroptics","imageName":"a-neuro.png"},
                {"uniqueName":"/Lotus/Types/Recipes/SharedComponent","name":"Shared","imageName":"one.png"},
                {"uniqueName":"/Lotus/Types/Recipes/BadComponent","name":"Bad","imageName":"../x.png"}]},
              {"uniqueName":"/Lotus/B","name":"B","type":"Warframe","category":"Warframes","masterable":true,"components":[
                {"uniqueName":"/Lotus/Types/Recipes/SharedComponent","name":"Shared","imageName":"two.png"}]}
            ]"#,
        )
        .unwrap();
        let mut names: Vec<_> = index.component_artwork_names().collect();
        names.sort_unstable();
        assert_eq!(names, ["a-neuro.png"]);
    }
}
