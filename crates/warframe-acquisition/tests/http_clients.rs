//! Every HTTP transport builds offline.
//!
//! reqwest is linked without a crypto provider and panics while building a client if none is
//! installed. One test per transport, so under nextest each runs in a fresh process where no
//! earlier client has installed the provider for it.

use warframe_acquisition::{
    InventoryHttpTransport, RelicsRunHttp, WarframeMarketHttp, WfcdCatalogHttp,
    WfcdRelicCatalogHttp,
};

#[test]
fn the_catalog_transport_builds() {
    assert!(WfcdCatalogHttp::new().is_ok());
}

#[test]
fn the_relic_catalog_transport_builds() {
    assert!(WfcdRelicCatalogHttp::new().is_ok());
}

#[test]
fn the_price_history_transport_builds() {
    assert!(RelicsRunHttp::new().is_some());
}

#[test]
fn the_inventory_transport_builds() {
    assert!(InventoryHttpTransport::new().is_ok());
}

#[test]
fn the_market_price_transport_builds() {
    assert!(WarframeMarketHttp::new().is_some());
}
