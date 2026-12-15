use std::time::Instant;

use slint::Model;

use super::State;
use crate::MainWindow;

/// Match only unambiguous catalogue identities. Sets use their finished item;
/// component rewards use the catalogue's unique reward-to-path index.
fn buy_artwork<'a>(catalog: &'a warframe_acquisition::CatalogIndex, name: &str) -> Option<&'a str> {
    if let Some(finished) = name.strip_suffix(" Set") {
        let mut matches = catalog
            .classified_items()
            .filter(|(_, item)| item.masterable() && item.name() == finished);
        let (path, _) = matches.next()?;
        return matches
            .next()
            .is_none()
            .then(|| catalog.artwork_name(path))
            .flatten();
    }
    if let Some(path) = catalog.unique_part_path_for_reward(name) {
        return catalog.artwork_name(path);
    }
    let mut matches = catalog.items().filter(|(_, item)| item.name() == name);
    let (path, _) = matches.next()?;
    matches
        .next()
        .is_none()
        .then(|| catalog.artwork_name(path))
        .flatten()
}

impl State {
    /// Resolve once when the selected Buy item changes; artwork loading stays on the
    /// collection loader and is polled by the normal artwork timer.
    pub(in crate::shell) fn prepare_buy_art(&self, ui: &MainWindow, item_id: &str, name: &str) {
        self.clear_buy_art(ui);
        let slices = self.slices.borrow();
        let Some(catalog) = slices.collection.overlay_data.catalog.as_deref() else {
            return;
        };
        let artwork = slices
            .selling
            .rows
            .iter()
            .find_map(|row| {
                (!item_id.is_empty() && row.listing_id == item_id)
                    .then(|| catalog.artwork_name(row.item.catalog_path()))
                    .flatten()
            })
            .or_else(|| buy_artwork(catalog, name));
        if let Some(artwork) = artwork {
            ui.set_public_listings_image_url(crate::present::artwork_url(artwork).into());
            self.invalidate_artwork();
        }
    }

    pub(in crate::shell) fn clear_buy_art(&self, ui: &MainWindow) {
        ui.set_public_listings_image_url("".into());
        ui.set_public_listings_has_image(false);
        ui.set_public_listings_image(Default::default());
        self.invalidate_artwork();
    }

    pub(in crate::shell) fn tick_market_order_art(
        &self,
        ui: &MainWindow,
        cache: &mut crate::collection::CollectionView,
    ) -> bool {
        if ui.get_market_show_buy() {
            let url = ui.get_public_listings_image_url();
            cache.set_relic_wanted(
                (!url.is_empty())
                    .then(|| url.to_string())
                    .into_iter()
                    .collect(),
            );
            if url.is_empty() || ui.get_public_listings_has_image() {
                return false;
            }
            if let Some(image) = cache.poll_relic_art(url.as_str()) {
                ui.set_public_listings_image(image);
                ui.set_public_listings_has_image(true);
                return false;
            }
            cache.request_relic_art(url.as_str(), Instant::now());
            return cache.art_pending(url.as_str());
        }
        let model = ui.get_market_orders();
        cache.set_relic_wanted(
            model
                .iter()
                .filter(|row| !row.image_url.is_empty())
                .map(|row| row.image_url.to_string())
                .collect(),
        );
        let now = Instant::now();
        let mut pending = false;
        for (index, mut row) in model.iter().enumerate() {
            if row.image_url.is_empty() || row.has_image {
                continue;
            }
            let url = row.image_url.as_str();
            if let Some(image) = cache.poll_relic_art(url) {
                row.has_image = true;
                row.image = image;
                model.set_row_data(index, row);
            } else {
                cache.request_relic_art(url, now);
                pending |= cache.art_pending(url);
            }
        }
        pending
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn buy_art_resolves_sets_and_rejects_ambiguous_names() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Frame/AshPrime","name":"Ash Prime","type":"Warframe","category":"Warframes","masterable":true,"imageName":"ash.png"},
          {"uniqueName":"/Lotus/Frame/Other","name":"Duplicate","type":"Warframe","category":"Warframes","masterable":true,"imageName":"one.png"},
          {"uniqueName":"/Lotus/Frame/Another","name":"Duplicate","type":"Warframe","category":"Warframes","masterable":true,"imageName":"two.png"}
        ]"#).unwrap();
        assert_eq!(
            super::buy_artwork(&catalog, "Ash Prime Set"),
            Some("ash.png")
        );
        assert_eq!(super::buy_artwork(&catalog, "Duplicate"), None);
        assert_eq!(super::buy_artwork(&catalog, "Duplicate Set"), None);
        assert_eq!(super::buy_artwork(&catalog, "Missing"), None);
    }
}
