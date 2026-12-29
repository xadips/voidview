//! Verified inventory paths for weapon component blueprints.
use super::{Listing, MarketItems};

const PARTS: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/";
const GHOULSAW: [(&str, &str, &str); 4] = [
    (
        "ghoulsaw_blade",
        "GrnGhoulSawBlade",
        "GrnGhoulSawBladeBlueprint",
    ),
    (
        "ghoulsaw_grip",
        "GrnGhoulSawHandle",
        "GrnGhoulSawHandleBlueprint",
    ),
    (
        "ghoulsaw_engine",
        "GrnGhoulSawEngine",
        "GrnGhoulSawEngineBlueprint",
    ),
    (
        "ghoulsaw_chassis",
        "GrnGhoulSawChassis",
        "GrnGhoulSawChassisBlueprint",
    ),
];

impl MarketItems {
    pub(super) fn part_blueprint_holding(&self, path: &str) -> Option<Listing<'_>> {
        let name = path.strip_prefix(PARTS)?;
        if !name.ends_with("Blueprint") || name.contains('/') {
            return None;
        }
        if let Some((slug, market, _)) = GHOULSAW.iter().find(|(_, _, held)| *held == name) {
            // A public identity for the held path makes the alias ambiguous.
            if self.by_path.contains_key(path) {
                return None;
            }
            let market_path = format!("{PARTS}{market}");
            if self.by_path.get(&market_path)?.len() != 1 {
                return None;
            }
            let listing = self.component_listing_variant(&market_path, "blueprint")?;
            return (self.public_slug(listing.item_id) == Some(*slug)).then_some(listing);
        }
        if self.by_path.get(path)?.len() != 1 {
            return None;
        }
        self.component_listing_variant(path, "blueprint")
    }

    pub(super) fn part_blueprint_row(
        &self,
        id: &str,
        rank: Option<u32>,
        subtype: Option<&str>,
    ) -> Option<String> {
        if rank.is_some() || subtype != Some("blueprint") {
            return None;
        }
        let path = self.catalog_path(id)?;
        let name = path.strip_prefix(PARTS)?;
        let held = if let Some((_, _, held)) = GHOULSAW
            .iter()
            .find(|(slug, market, _)| *market == name && self.public_slug(id) == Some(*slug))
        {
            format!("{PARTS}{held}")
        } else {
            path.to_owned()
        };
        (self.part_blueprint_holding(&held)?.item_id == id).then_some(held)
    }
}
