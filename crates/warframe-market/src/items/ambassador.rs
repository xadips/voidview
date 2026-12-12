//! Verified in-game Ambassador blueprint identities. Crafted components are not tradable.
use super::{Listing, MarketItems, MarketSet};

pub(super) const ROOT: &str = "/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle";
const MAIN: &str = "/Lotus/Types/Recipes/Weapons/CrpArSniperBlueprint";
const PARTS: [(&str, &str, &str); 3] = [
    (
        "ambassador_barrel",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperBarrel",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorBarrelBlueprint",
    ),
    (
        "ambassador_receiver",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperReceiver",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorReceiverBlueprint",
    ),
    (
        "ambassador_stock",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperStock",
        "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorStockBlueprint",
    ),
];

impl MarketItems {
    /// Whether a published subtype is actionable given verified in-game tradeability.
    /// Public item shapes remain unchanged for quotes and parsing.
    pub fn actionable_subtype(&self, id: &str, subtype: &str) -> bool {
        if subtype != "crafted" {
            return true;
        }
        let identity = (self.public_slug(id), self.catalog_path(id));
        identity != (Some("ambassador_set"), Some(ROOT))
            && !PARTS
                .iter()
                .any(|(slug, path, _)| identity == (Some(*slug), Some(*path)))
    }

    pub(super) fn ambassador_holding(&self, path: &str) -> Option<Listing<'_>> {
        let (slug, market_path, _) = PARTS.iter().find(|(_, _, held)| *held == path)?;
        // A competing entry for the inventory path makes this association ambiguous.
        if self.by_path.contains_key(path) {
            return None;
        }
        let listing = self.component_listing_variant(market_path, "blueprint")?;
        (self.public_slug(listing.item_id) == Some(*slug)).then_some(listing)
    }

    pub(super) fn ambassador_row(
        &self,
        id: &str,
        rank: Option<u32>,
        subtype: Option<&str>,
    ) -> Option<String> {
        if rank.is_some() || subtype != Some("blueprint") {
            return None;
        }
        let (_, _, path) = PARTS.iter().find(|(slug, market_path, _)| {
            self.public_slug(id) == Some(*slug) && self.catalog_path(id) == Some(*market_path)
        })?;
        (self.ambassador_holding(path)?.item_id == id).then(|| (*path).to_owned())
    }

    /// True only when the exact verified four blueprint members are present once each.
    pub fn ambassador_blueprint_members(&self, set: &MarketSet) -> bool {
        let Some(root) = self.set_listing_variant(ROOT, Some("blueprint")) else {
            return false;
        };
        if self.set_slug(root.item_id) != Some("ambassador_set") || set.members.len() != 4 {
            return false;
        }
        let Some(main) = self.holding_listing(MAIN) else {
            return false;
        };
        let mut ids = vec![main.item_id];
        for (_, _, path) in PARTS {
            let Some(listing) = self.ambassador_holding(path) else {
                return false;
            };
            ids.push(listing.item_id);
        }
        ids.iter().all(|id| {
            set.members
                .iter()
                .filter(|member| member.item_id == *id && member.quantity == 1)
                .count()
                == 1
        })
    }
}
