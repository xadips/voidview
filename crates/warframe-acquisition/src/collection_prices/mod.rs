//! Collection-wide prices from warframe.market's daily dump, with live checks for held items.

mod fetch;
mod parse;
mod turnover;
pub use turnover::{
    TurnoverCache, TurnoverDay, TurnoverEntry, TurnoverKey, TurnoverRanking, TurnoverSnapshot,
};

#[cfg(feature = "live")]
pub use fetch::RelicsRunHttp;
pub use fetch::{
    CollectionPriceCache, CollectionPriceSource, DUMP_LOOKBACK_DAYS, MAX_DUMP_BYTES, PriceFetch,
    RELICS_RUN_HISTORY_URL, civil_date, dump_is_current, latest_dump,
};
pub use parse::{PriceDumpError, PriceTable, relic_base};
