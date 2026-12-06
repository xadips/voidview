//! Catalogue identity access and relic reward projections.
use super::*;

impl CatalogIndex {
    pub(super) fn index_relic_item(&mut self, item: &WfcdItem) {
        if let Some(table) = crate::relic_catalog::item_table(
            &item.unique_name,
            &item.name,
            item.image_name.as_deref(),
            item.rewards.as_ref(),
        ) {
            self.relic_tables
                .entry(item.unique_name.clone())
                .or_default()
                .push(table);
            if let Some(rewards) = item.rewards.as_ref().and_then(serde_json::Value::as_array) {
                for reward in rewards {
                    let Some(item_value) = reward.get("item") else {
                        continue;
                    };
                    let Some(name) = item_value.get("name").and_then(serde_json::Value::as_str)
                    else {
                        continue;
                    };
                    let Some(path) = item_value
                        .get("uniqueName")
                        .and_then(serde_json::Value::as_str)
                    else {
                        continue;
                    };
                    if valid_unique_name(path) && path != item.unique_name {
                        self.relic_reward_paths
                            .entry(item.unique_name.clone())
                            .or_default()
                            .entry(name.trim().to_owned())
                            .or_default()
                            .insert(path.to_owned());
                    }
                }
            }
        }
    }

    /// Reward rows from the item catalogue for one exact relic refinement.
    pub fn relic_tables(&self, path: &str) -> &[crate::RelicDropTable] {
        self.relic_tables.get(path).map_or(&[], Vec::as_slice)
    }

    /// Validated item-catalogue relic records, grouped by exact refinement path.
    pub fn relic_table_groups(&self) -> impl Iterator<Item = (&str, &[crate::RelicDropTable])> {
        self.relic_tables
            .iter()
            .map(|(path, rows)| (path.as_str(), rows.as_slice()))
    }

    pub fn has_relic_tables(&self) -> bool {
        !self.relic_tables.is_empty()
    }

    /// Reward identities supplied by the moving item catalogue for this exact row.
    pub fn relic_reward_paths(&self, path: &str, name: &str) -> Option<&BTreeSet<String>> {
        self.relic_reward_paths.get(path)?.get(name)
    }
    /// Every catalogued identity, including entries without an inventory category. Consumers
    /// matching a display name must consider these entries when detecting ambiguous names.
    pub fn items(&self) -> impl Iterator<Item = (&str, &CatalogMetadata)> {
        self.items
            .iter()
            .map(|(path, metadata)| (path.as_str(), metadata))
    }

    pub fn resolve(&self, unique_name: &str) -> Option<&CatalogMetadata> {
        self.items.get(unique_name)
    }
}
