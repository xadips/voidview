use std::sync::{Arc, Weak};

use runtime::collection::{CatalogRead, ItemData};
use runtime::{BackendError, CancelToken};
use warframe_acquisition::CatalogLoadSource;

use super::{CancellableCatalog, LiveItemData, catalog_error};

pub(super) struct HeldCatalog {
    index: Weak<warframe_acquisition::CatalogIndex>,
    source: CatalogLoadSource,
    fetched_unix: u64,
    coverage: Option<String>,
}

impl HeldCatalog {
    pub(super) fn from_read(read: &CatalogRead) -> Option<Self> {
        Some(Self {
            index: Arc::downgrade(read.index.as_ref()?),
            source: read.source,
            fetched_unix: read.fetched_unix,
            coverage: read.coverage.clone(),
        })
    }

    pub(super) fn upgrade(&self) -> Option<CatalogRead> {
        Some(CatalogRead {
            index: Some(self.index.upgrade()?),
            source: self.source,
            fetched_unix: self.fetched_unix,
            coverage: self.coverage.clone(),
        })
    }
}

impl LiveItemData {
    pub(super) fn load_combined_catalog(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<CatalogRead, BackendError> {
        // The public manifest is checked more often than the larger community catalogue.
        let cached = if self.recipes_enabled && !self.offline {
            self.catalog.load_cached().ok().filter(|load| {
                self.now_unix()
                    .max(now_unix)
                    .saturating_sub(load.fetched_unix())
                    < 7 * 24 * 3600
            })
        } else {
            None
        };
        let reused_community = cached.is_some();
        let load = cached.map_or_else(
            || {
                self.catalog.load_with_clock(
                    &CancellableCatalog {
                        source: Arc::clone(&self.catalog_source),
                        cancel,
                    },
                    &|| self.now_unix(),
                )
            },
            Ok,
        );
        match load {
            Ok(load) => {
                let mut source = load.source();
                let mut fetched_unix = load.fetched_unix();
                let mut index = load.into_index();
                let (public, public_ok) = if !self.recipes_enabled {
                    (None, false)
                } else if self.offline {
                    (self.public_catalog.apply_cached(&mut index), false)
                } else {
                    self.public_catalog
                        .refresh(&mut index, cancel, self.now_unix().max(now_unix))
                };
                if public_ok {
                    if let Some(read) = &public {
                        fetched_unix = fetched_unix.max(read.fetched_unix);
                    }
                    if public.as_ref().is_some_and(|read| read.supplements_checked) {
                        if reused_community {
                            source = CatalogLoadSource::Network;
                        }
                    } else {
                        source = CatalogLoadSource::StaleCache;
                    }
                } else if self.recipes_enabled && !self.offline {
                    source = CatalogLoadSource::StaleCache;
                }

                Ok(CatalogRead {
                    source,
                    fetched_unix,
                    coverage: public.map(|read| read.coverage),
                    index: Some(Arc::new(index)),
                })
            }
            Err(error) if self.recipes_enabled => {
                let mut index = warframe_acquisition::CatalogIndex::default();
                let fetched_unix = if self.offline {
                    self.public_catalog.apply_cached(&mut index)
                } else {
                    self.public_catalog
                        .fetch(&mut index, cancel, self.now_unix().max(now_unix))
                        .ok()
                        .or_else(|| {
                            if cancel.is_cancelled() {
                                None
                            } else {
                                self.public_catalog.apply_cached(&mut index)
                            }
                        })
                };
                if let Some(public) = fetched_unix {
                    Ok(CatalogRead {
                        source: CatalogLoadSource::StaleCache,
                        fetched_unix: public.fetched_unix,
                        coverage: Some(public.coverage),
                        index: Some(Arc::new(index)),
                    })
                } else {
                    Err(catalog_error(error))
                }
            }
            Err(error) => Err(catalog_error(error)),
        }
    }
}
