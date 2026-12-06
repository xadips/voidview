use std::sync::Arc;

use warframe_acquisition::PriceTable;
use warframe_market::MarketItems;

use crate::slices::same_arc;

/// warframe.market's daily statistics (via the relics.run dump). Compares by identity, so a new
/// dump publishes a new slice.
#[derive(Clone, Default)]
pub struct DailyEstimates {
    pub(super) prices: Option<Arc<PriceTable>>,
}

impl PartialEq for DailyEstimates {
    fn eq(&self, other: &Self) -> bool {
        same_arc(self.prices.as_ref(), other.prices.as_ref())
    }
}

impl std::fmt::Debug for DailyEstimates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DailyEstimates")
            .field("dump_date", &self.dump_date())
            .finish()
    }
}

impl DailyEstimates {
    /// The UTC day the statistics describe, as `YYYY-MM-DD`.
    pub fn dump_date(&self) -> Option<&str> {
        self.prices
            .as_deref()
            .map(PriceTable::dump_date)
            .filter(|date| !date.is_empty())
    }

    /// The estimate for one variant of the item warframe.market calls `name`. The caller has
    /// already established that no other item shares that name and variant.
    pub fn price(&self, name: &str, subtype: Option<&str>, rank: Option<u32>) -> Option<u32> {
        self.prices
            .as_deref()?
            .exact_listing_price(name, subtype, rank)
    }
}

pub(super) fn estimate(
    items: &MarketItems,
    table: &PriceTable,
    listing: &warframe_market::Listing<'_>,
) -> Option<u32> {
    let public_name = items
        .name(listing.item_id)
        .filter(|_| items.quote_identity_is_unique(listing))?;
    table.exact_listing_price(public_name, listing.subtype, listing.rank)
}
