//! Public relic projections resolved against DE's item and recipe exports.
mod merge;
use merge::merge;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use crate::rivens::{Http, INDEX_MAX_COMPRESSED, INDEX_MAX_DECODED, decode_lzma};
use runtime::CancelToken;
use warframe_acquisition::{CatalogFetch, RelicCatalogSource, WfcdRelicCatalogHttp};

pub(crate) struct PublicRelics {
    baseline: WfcdRelicCatalogHttp,
    http: Http,
    directory: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct ExportCache {
    manifests: Vec<String>,
    payloads: Vec<String>,
}

impl PublicRelics {
    pub(crate) fn new(directory: PathBuf) -> Option<Self> {
        Some(Self {
            baseline: WfcdRelicCatalogHttp::new().ok()?,
            http: Http::export_only()?,
            directory,
        })
    }
}

impl RelicCatalogSource for PublicRelics {
    fn snapshot_date(&self) -> Option<&'static str> {
        Some("DE Public Export")
    }

    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        self.fetch_inner(&CancelToken::new())
    }
    fn open_cancellable(
        &self,
        cancelled: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        let cancel = CancelToken::new();
        let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let monitor_active = active.clone();
        let monitor_cancel = cancel.clone();
        let monitor = std::thread::spawn(move || {
            while monitor_active.load(std::sync::atomic::Ordering::Acquire) {
                if cancelled() {
                    monitor_cancel.cancel();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let result = self.fetch_inner(&cancel);
        active.store(false, std::sync::atomic::Ordering::Release);
        let _ = monitor.join();
        result.map(|body| Box::new(std::io::Cursor::new(body)) as Box<dyn Read + Send>)
    }
}

impl PublicRelics {
    fn fetch_inner(&self, cancel: &CancelToken) -> Result<Vec<u8>, CatalogFetch> {
        self.fetch_attempt(cancel, true)
    }

    fn fetch_attempt(
        &self,
        cancel: &CancelToken,
        reuse_cache: bool,
    ) -> Result<Vec<u8>, CatalogFetch> {
        let endpoints = crate::rivens::Endpoints::default();
        let compressed = self
            .http
            .get(&endpoints.index, INDEX_MAX_COMPRESSED, cancel)
            .map_err(|_| CatalogFetch::Unavailable)?;
        let index =
            decode_lzma(&compressed, INDEX_MAX_DECODED).map_err(|_| CatalogFetch::Unavailable)?;
        let index = std::str::from_utf8(&index).map_err(|_| CatalogFetch::Unavailable)?;
        let names = [
            "ExportRelicArcane",
            "ExportRecipes",
            "ExportResources",
            "ExportWarframes",
            "ExportWeapons",
            "ExportSentinels",
            "ExportUpgrades",
        ];
        let cache_path = self.directory.join("public-relic-exports.json");
        let cached = reuse_cache
            .then(|| crate::regular_file::read_json::<ExportCache>(&cache_path, 200 * 1024 * 1024))
            .flatten();
        let mut reused = false;
        let mut exports = Vec::new();
        let mut manifests = Vec::new();
        for (position, name) in names.into_iter().enumerate() {
            let manifest = riven::manifest_name(index, &format!("{name}_en.json"))
                .ok_or(CatalogFetch::Unavailable)?;
            let bytes = if let Some(payload) = cached.as_ref().and_then(|cache| {
                (cache.manifests.get(position) == Some(&manifest))
                    .then(|| cache.payloads.get(position))
                    .flatten()
            }) {
                reused = true;
                payload.as_bytes().to_vec()
            } else {
                self.http
                    .get(
                        &format!("{}{manifest}", endpoints.manifest),
                        16 * 1024 * 1024,
                        cancel,
                    )
                    .map_err(|_| CatalogFetch::Unavailable)?
            };
            manifests.push(manifest);
            exports.push(bytes);
        }
        let drops = crate::public_drops::source::fetch(&self.directory, cancel);
        let baseline = warframe_acquisition::RelicCatalogCache::new(&self.directory)
            .validated_rows()
            .ok()
            .or_else(|| self.baseline.fetch().ok())
            .unwrap_or_else(|| b"[]".to_vec());
        if cancel.is_cancelled() {
            return Err(CatalogFetch::Unavailable);
        }
        let coverage = match &drops {
            Some(read) if read.revalidated => format!("{} · drop tables checked", manifests[0]),
            Some(read) => format!(
                "{} · drop tables retained {}",
                manifests[0],
                read.modified.as_deref().unwrap_or("date unknown")
            ),
            None => format!("{} · drop tables unavailable", manifests[0]),
        };
        let merged = match merge(
            &baseline,
            &exports,
            drops.as_ref().map(|read| &read.tables),
            drops.as_ref().is_some_and(|read| read.revalidated),
            Some(&coverage),
        ) {
            Ok(merged) => merged,
            Err(_) if reused && !cancel.is_cancelled() => return self.fetch_attempt(cancel, false),
            Err(error) => return Err(error),
        };
        if cancel.is_cancelled() {
            return Err(CatalogFetch::Unavailable);
        }
        let cache = ExportCache {
            manifests,
            payloads: exports
                .into_iter()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .collect(),
        };
        if let Ok(bytes) = serde_json::to_vec(&cache) {
            let _ = std::fs::create_dir_all(&self.directory);
            let _ = crate::regular_file::write_atomic(&cache_path, &bytes);
        }
        Ok(merged)
    }
}
