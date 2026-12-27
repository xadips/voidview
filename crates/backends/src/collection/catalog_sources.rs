//! Sources that run with cancellation or report unavailable when setup fails.
use super::*;

/// A source whose client could not be built; every request is unavailable.
pub(super) struct Unavailable;

impl CatalogSource for Unavailable {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        Err(CatalogFetch::Unavailable)
    }
}

impl RelicCatalogSource for Unavailable {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        Err(CatalogFetch::Unavailable)
    }
}

impl CollectionPriceSource for Unavailable {
    fn fetch(&self, _date: &str) -> Result<Vec<u8>, PriceFetch> {
        Err(PriceFetch::Unavailable)
    }
}

impl MarketPriceSource for Unavailable {
    fn lowest_sell(&self, _name: &str) -> PriceLookup {
        PriceLookup::Unavailable
    }
}

pub(super) fn relic_cache_requires_upgrade(source: Option<&str>, revision: Option<&str>) -> bool {
    source == Some("DE Public Export")
        && !revision.is_some_and(|value| value.starts_with("ExportRelicArcane_en.json!"))
}

pub(super) struct CancellableRelics<'a> {
    pub(super) source: Arc<dyn RelicCatalogSource + Send + Sync>,
    pub(super) cancel: &'a CancelToken,
}

impl RelicCatalogSource for CancellableRelics<'_> {
    fn snapshot_date(&self) -> Option<&'static str> {
        self.source.snapshot_date()
    }

    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        let source = Arc::clone(&self.source);
        public_read(self.cancel, move || source.fetch()).unwrap_or(Err(CatalogFetch::Unavailable))
    }

    fn open(&self) -> Result<Box<dyn std::io::Read + Send>, CatalogFetch> {
        let source = Arc::clone(&self.source);
        let cancel = self.cancel.clone();
        open_catalog(self.cancel, move || source.open_cancellable(&cancel))
    }
}

pub(super) struct CancellableDump<'a> {
    pub(super) source: Arc<dyn CollectionPriceSource + Send + Sync>,
    pub(super) cancel: &'a CancelToken,
}

impl CollectionPriceSource for CancellableDump<'_> {
    fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch> {
        let source = Arc::clone(&self.source);
        let date = date.to_owned();
        public_read(self.cancel, move || source.fetch(&date))
            .unwrap_or(Err(PriceFetch::Unavailable))
    }
}

pub(super) fn item_attempt_name(kind: runtime::collection::ItemKind) -> &'static str {
    match kind {
        runtime::collection::ItemKind::Catalog => "catalog",
        runtime::collection::ItemKind::Relics => "relics",
        runtime::collection::ItemKind::Recipes => "recipes",
        runtime::collection::ItemKind::Prices => "prices",
    }
}
