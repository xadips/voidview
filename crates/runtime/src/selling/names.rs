//! Public names for holdings whose inventory labels lack a market variant.
use std::sync::Arc;

use warframe_acquisition::CatalogIndex;
use warframe_market::{Listing, MarketItems};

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
    } else if catalog.is_some_and(|catalog| catalog.resolve(row.catalog_path()).is_none())
        && listing.subtype.is_none()
        && let Some(name) = items.name(listing.item_id)
    {
        row.name = name.to_owned();
    }
}
