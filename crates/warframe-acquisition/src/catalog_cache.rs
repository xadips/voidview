use std::{
    io::{Cursor, Read},
    path::PathBuf,
};

#[cfg(feature = "live")]
use reqwest::blocking::Client;
use thiserror::Error;

#[cfg(feature = "live")]
use crate::catalog_source::{catalog_client, fetch_bounded, open_response};

use crate::{
    CatalogFetch, CatalogIndex, CatalogSource, RelicRewardIndex, catalog_fast_cache,
    catalog_generation,
};

pub const WFCD_RELICS_JSON_URL: &str = "https://raw.githubusercontent.com/WFCD/warframe-items/81c893536dee6de23fbf114cf52d1b01d23bd65d/data/json/Relics.json";
pub trait RelicCatalogSource {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch>;
    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        self.fetch()
            .map(|body| Box::new(Cursor::new(body)) as Box<dyn Read + Send>)
    }
    fn open_cancellable(
        &self,
        _cancelled: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        self.open()
    }
    /// Publication date of this source's pinned snapshot, when verified.
    fn snapshot_date(&self) -> Option<&'static str> {
        None
    }
}

#[cfg(feature = "live")]
pub struct WfcdRelicCatalogHttp {
    client: Client,
}

#[cfg(feature = "live")]
impl WfcdRelicCatalogHttp {
    pub fn new() -> Result<Self, CatalogFetch> {
        Ok(Self {
            client: catalog_client()?,
        })
    }
}

#[cfg(feature = "live")]
impl RelicCatalogSource for WfcdRelicCatalogHttp {
    fn snapshot_date(&self) -> Option<&'static str> {
        Some("2026-07-24")
    }

    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        fetch_bounded(&self.client, WFCD_RELICS_JSON_URL)
    }
    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        open_response(&self.client, WFCD_RELICS_JSON_URL).map(|body| Box::new(body) as Box<_>)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogLoadSource {
    Network,
    StaleCache,
}
/// A loaded catalogue and where it came from.
pub struct CacheLoad<I> {
    index: I,
    source: CatalogLoadSource,
    fetched_unix: u64,
    snapshot_date: Option<String>,
}

pub type CatalogLoad = CacheLoad<CatalogIndex>;
pub type RelicCatalogLoad = CacheLoad<RelicRewardIndex>;

impl<I> CacheLoad<I> {
    fn new(
        index: I,
        source: CatalogLoadSource,
        fetched_unix: u64,
        snapshot_date: Option<String>,
    ) -> Self {
        Self {
            index,
            source,
            fetched_unix,
            snapshot_date,
        }
    }

    /// Publication date of the pinned snapshot, when verified.
    pub fn snapshot_date(&self) -> Option<&str> {
        self.snapshot_date.as_deref()
    }

    pub const fn index(&self) -> &I {
        &self.index
    }

    pub fn into_index(self) -> I {
        self.index
    }

    pub const fn source(&self) -> CatalogLoadSource {
        self.source
    }

    pub const fn fetched_unix(&self) -> u64 {
        self.fetched_unix
    }
}

#[derive(Debug, Error)]
pub enum CatalogCacheError {
    #[error("no valid Warframe catalog is available")]
    Unavailable,
    #[error("catalog cache could not be updated")]
    CacheWrite,
}

// Track inputs that are decoded into a fresh index. The streaming digest of a
// full generation during compact reopen does not materialize any rows.
#[derive(Default)]
struct CatalogWork {
    generation_bytes: u64,
    projection_bytes: usize,
}

impl Drop for CatalogWork {
    fn drop(&mut self) {
        const LARGE_GENERATION: u64 = 16 * 1024 * 1024;
        const LARGE_PROJECTION: usize = 4 * 1024 * 1024;
        if self.generation_bytes >= LARGE_GENERATION || self.projection_bytes >= LARGE_PROJECTION {
            heap_release::request();
        }
    }
}

pub struct CatalogCache {
    directory: PathBuf,
}
impl CatalogCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }
    pub fn load(
        &self,
        source: &dyn CatalogSource,
        now_unix: u64,
    ) -> Result<CatalogLoad, CatalogCacheError> {
        self.load_with_clock(source, &|| now_unix)
    }

    /// Reads the clock only after the fetched payload has been validated.
    pub fn load_with_clock(
        &self,
        source: &dyn CatalogSource,
        clock: &dyn Fn() -> u64,
    ) -> Result<CatalogLoad, CatalogCacheError> {
        let mut work = CatalogWork::default();
        if let Ok(body) = source.open()
            && let Ok((catalog, items)) = catalog_generation::parse_download(
                body,
                &self.directory,
                &mut work.generation_bytes,
            )
        {
            let projection = catalog_fast_cache::prepare(&items);
            if let Ok(index) = CatalogIndex::from_items(items) {
                let now_unix = clock();
                let source_hash = catalog_generation::store(
                    catalog,
                    &self.directory,
                    now_unix,
                    catalog_generation::GenerationKind::Items,
                    None,
                )?
                .expect("item generation hash");
                if let Some(payload) = projection {
                    catalog_fast_cache::store(&self.directory, source_hash, now_unix, &payload);
                }
                return Ok(CatalogLoad::new(
                    index,
                    CatalogLoadSource::Network,
                    now_unix,
                    None,
                ));
            }
        }
        self.load_cached_with_work(&mut work)
    }

    pub fn load_cached(&self) -> Result<CatalogLoad, CatalogCacheError> {
        self.load_cached_with_work(&mut CatalogWork::default())
    }

    fn load_cached_with_work(
        &self,
        work: &mut CatalogWork,
    ) -> Result<CatalogLoad, CatalogCacheError> {
        if let Some((fetched_unix, items)) =
            catalog_fast_cache::load(&self.directory, &mut work.projection_bytes)
            && let Ok(index) = CatalogIndex::from_items(items)
        {
            return Ok(CatalogLoad::new(
                index,
                CatalogLoadSource::StaleCache,
                fetched_unix,
                None,
            ));
        }
        let catalog_generation::LoadedGeneration {
            fetched_unix,
            source_hash,
            items,
            ..
        } = catalog_generation::load(
            &self.directory,
            &mut work.generation_bytes,
            catalog_generation::GenerationKind::Items,
        )?;
        let source_hash = source_hash.expect("item generation hash");

        let projection = catalog_fast_cache::prepare(&items);
        let index = CatalogIndex::from_items(items).map_err(|_| CatalogCacheError::Unavailable)?;
        if let Some(payload) = projection {
            catalog_fast_cache::store(&self.directory, source_hash, fetched_unix, &payload);
        }
        Ok(CatalogLoad::new(
            index,
            CatalogLoadSource::StaleCache,
            fetched_unix,
            None,
        ))
    }
}

pub struct RelicCatalogCache {
    directory: PathBuf,
}

impl RelicCatalogCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub fn load(
        &self,
        source: &dyn RelicCatalogSource,
        now_unix: u64,
    ) -> Result<RelicCatalogLoad, CatalogCacheError> {
        self.load_with_clock(source, &|| now_unix)
    }

    /// Reads the clock only after the fetched payload has been validated.
    pub fn load_with_clock(
        &self,
        source: &dyn RelicCatalogSource,
        clock: &dyn Fn() -> u64,
    ) -> Result<RelicCatalogLoad, CatalogCacheError> {
        if let Ok(body) = source.open()
            && let Ok((catalog, records)) =
                catalog_generation::parse_download(body, &self.directory, &mut 0)
        {
            let index = RelicRewardIndex::from_records(records);
            if index.reward_names().next().is_none() {
                return self.load_cached();
            }
            let snapshot_date = index
                .source_revision()
                .map(str::to_owned)
                .or_else(|| source.snapshot_date().map(str::to_owned));
            let now_unix = clock();
            catalog_generation::store(
                catalog,
                &self.directory,
                now_unix,
                catalog_generation::GenerationKind::Relics,
                snapshot_date.as_deref(),
            )?;
            return Ok(RelicCatalogLoad::new(
                index,
                CatalogLoadSource::Network,
                now_unix,
                snapshot_date,
            ));
        }
        self.load_cached()
    }

    /// Return the same validated generation used for historical enrichment.
    pub fn validated_rows(&self) -> Result<Vec<u8>, CatalogCacheError> {
        let loaded: catalog_generation::LoadedGeneration<crate::relic_catalog::RelicRecord> =
            catalog_generation::load(
                &self.directory,
                &mut 0,
                catalog_generation::GenerationKind::Relics,
            )?;
        if loaded.items.len() > 20_000 || loaded.items.iter().any(|record| !record.is_bounded()) {
            return Err(CatalogCacheError::Unavailable);
        }
        let index = RelicRewardIndex::from_records(loaded.items.clone());
        if index.reward_names().next().is_none() {
            return Err(CatalogCacheError::Unavailable);
        }
        serde_json::to_vec(&loaded.items).map_err(|_| CatalogCacheError::Unavailable)
    }

    pub fn load_cached(&self) -> Result<RelicCatalogLoad, CatalogCacheError> {
        let catalog_generation::LoadedGeneration {
            fetched_unix,
            snapshot_date,
            items: records,
            ..
        } = catalog_generation::load(
            &self.directory,
            &mut 0,
            catalog_generation::GenerationKind::Relics,
        )?;
        let index = RelicRewardIndex::from_records(records);
        if index.reward_names().next().is_none() {
            return Err(CatalogCacheError::Unavailable);
        }
        Ok(RelicCatalogLoad::new(
            index,
            CatalogLoadSource::StaleCache,
            fetched_unix,
            snapshot_date,
        ))
    }
}
