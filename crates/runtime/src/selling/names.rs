//! Public names for holdings whose inventory labels lack a market variant.
use std::sync::Arc;

use warframe_acquisition::CatalogIndex;
use warframe_market::{Listing, MarketItems};

use super::SellingRow;
use crate::collection::CollectionRow;

pub(super) fn describe(
    row: &mut CollectionRow,
    listing: &Listing<'_>,
    items: &MarketItems,
    catalog: Option<&Arc<CatalogIndex>>,
) {
    if listing.subtype == Some("blueprint") {
        if let Some(name) = items.name(listing.item_id) {
            row.name = if name.to_lowercase().ends_with(" blueprint") {
                name.to_owned()
            } else {
                format!("{name} Blueprint")
            };
        }
    } else if (matches!(
        row.catalog_path(),
        "/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPMod"
            | "/Lotus/Upgrades/Mods/Melee/Expert/WeaponMeleeStatusChanceSPMod"
    ) || row.catalog_path().contains("/Fish/")
        || row.catalog_path().contains("/Items/Gems/")
        || row
            .catalog_path()
            .starts_with("/Lotus/Upgrades/Mods/Randomized/")
        || (listing.subtype.is_none()
            && catalog.is_some_and(|catalog| catalog.resolve(row.catalog_path()).is_none())))
        && let Some(name) = items.name(listing.item_id)
    {
        row.name = name.to_owned();
    }
}

/// A sculpture is owned, but its installed stars and hence its market variant are unknown.
pub(super) fn sculpture(row: &CollectionRow, items: &MarketItems) -> Option<SellingRow> {
    let (name, slug) = items.sculpture_for_holding(&row.id)?;
    let mut item = row.clone();
    item.name = name.to_owned();
    item.platinum = None;
    item.platinum_ceiling = None;
    item.market_name = None;
    item.live = false;
    Some(SellingRow {
        item,
        listing_slug: Some(slug.to_owned()),
        ..SellingRow::default()
    })
}
