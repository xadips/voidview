//! Bounded public recipe export and its last validated cache.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use atomicwrites::{AtomicFile, OverwriteBehavior};
use runtime::collection::CraftCatalogRead;
use runtime::{BackendError, CancelToken};
use serde::{Deserialize, Serialize};
use warframe_acquisition::CraftCatalog;

use crate::rivens::{Http, INDEX_MAX_COMPRESSED, INDEX_MAX_DECODED, decode_lzma};

const RECIPE_EXPORT: &str = "ExportRecipes_en.json";
const RECIPE_MAX_BYTES: usize = 16 * 1024 * 1024;
const CACHE_MAX_BYTES: u64 = 2 * RECIPE_MAX_BYTES as u64 + INDEX_MAX_DECODED as u64 * 2 + 4096;
const CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    fetched_unix: u64,
    modified_unix: Option<u64>,
    manifest: String,
    payload: String,
}

pub(crate) struct RecipeSource {
    directory: PathBuf,
    index: String,
    manifest: String,
    http: Option<Http>,
}

impl RecipeSource {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            index: "https://origin.warframe.com/PublicExport/index_en.txt.lzma".to_owned(),
            manifest: "https://content.warframe.com/PublicExport/Manifest/".to_owned(),
            http: Http::export_only(),
        }
    }

    fn cache_path(&self) -> PathBuf {
        self.directory.join("craft-recipes.json")
    }

    pub(crate) fn cached(&self) -> Option<CraftCatalogRead> {
        let file = crate::regular_file::open(&self.cache_path())?;
        if file.metadata().ok()?.len() > CACHE_MAX_BYTES {
            return None;
        }
        let cache: CacheFile = serde_json::from_reader(file.take(CACHE_MAX_BYTES)).ok()?;
        if cache.version != CACHE_VERSION
            || riven::manifest_name(&cache.manifest, RECIPE_EXPORT).as_deref()
                != Some(cache.manifest.as_str())
        {
            return None;
        }
        let index = CraftCatalog::from_export(cache.payload.as_bytes()).ok()?;
        Some(CraftCatalogRead {
            index: Arc::new(index),
            fetched_unix: cache.fetched_unix,
            modified_unix: cache.modified_unix,
            manifest: cache.manifest,
        })
    }

    pub(crate) fn fetch(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<CraftCatalogRead, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let http = self
            .http
            .as_ref()
            .ok_or_else(|| BackendError::Unavailable("Recipe data source unavailable".into()))?;
        let compressed = http
            .get(&self.index, INDEX_MAX_COMPRESSED, cancel)
            .map_err(|error| error.into_backend())?;
        let decoded = decode_lzma(&compressed, INDEX_MAX_DECODED)
            .map_err(|_| BackendError::Unavailable("Invalid recipe export index".into()))?;
        let index_text = std::str::from_utf8(&decoded)
            .map_err(|_| BackendError::Unavailable("Invalid recipe export index".into()))?;
        let manifest = riven::manifest_name(index_text, RECIPE_EXPORT)
            .ok_or_else(|| BackendError::Unavailable("Recipe export is missing".into()))?;
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let (bytes, modified_unix) = http
            .get_with_modified(
                &format!("{}{manifest}", self.manifest),
                RECIPE_MAX_BYTES,
                cancel,
            )
            .map_err(|error| error.into_backend())?;
        let index = CraftCatalog::from_export(&bytes)
            .map_err(|_| BackendError::Unavailable("Invalid recipe export".into()))?;
        let payload = String::from_utf8(bytes)
            .map_err(|_| BackendError::Unavailable("Invalid recipe export".into()))?;
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let cache = CacheFile {
            version: CACHE_VERSION,
            fetched_unix: now_unix,
            modified_unix,
            manifest: manifest.clone(),
            payload,
        };
        if let Ok(bytes) = serde_json::to_vec(&cache) {
            let saved = fs::create_dir_all(&self.directory).is_ok()
                && AtomicFile::new(self.cache_path(), OverwriteBehavior::AllowOverwrite)
                    .write(|file| file.write_all(&bytes).and_then(|()| file.sync_all()))
                    .is_ok();
            if !saved {
                tracing::warn!("the recipe cache could not be written");
            }
        }
        Ok(CraftCatalogRead {
            index: Arc::new(index),
            fetched_unix: now_unix,
            modified_unix,
            manifest,
        })
    }

    #[cfg(test)]
    fn with_urls(mut self, index: String, manifest: String) -> Self {
        self.index = index;
        self.manifest = manifest;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "ExportRecipes_en.json!00_abc";
    const BODY: &str = r#"{"ExportRecipes":[{"uniqueName":"/Lotus/Recipes/A","resultType":"/Lotus/Items/A","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":2,"ingredients":[{"ItemType":"/Lotus/Items/B","ItemCount":1,"ProductCategory":"MiscItems"}]}]}"#;

    fn compressed(text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        lzma_rs::lzma_compress(&mut std::io::BufReader::new(text.as_bytes()), &mut bytes).unwrap();
        bytes
    }

    #[test]
    fn fetches_validated_recipe_export_and_retains_cache_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut good = mockito::Server::new();
        let _index = good
            .mock("GET", "/index")
            .with_status(200)
            .with_body(compressed(NAME))
            .create();
        let _export = good
            .mock("GET", format!("/m/{NAME}").as_str())
            .with_status(200)
            .with_header("Last-Modified", "Mon, 21 Sep 2026 21:06:47 GMT")
            .with_body(BODY)
            .create();
        let source = RecipeSource::new(dir.path().to_owned()).with_urls(
            format!("{}/index", good.url()),
            format!("{}/m/", good.url()),
        );
        let result = source.fetch(123, &CancelToken::new()).unwrap();
        assert_eq!(result.index.result_count(), 1);
        assert_eq!(result.fetched_unix, 123);
        assert!(result.modified_unix.is_some());
        assert_eq!(source.cached().unwrap().manifest, NAME);

        let mut bad = mockito::Server::new();
        let _index = bad.mock("GET", "/index").with_status(503).create();
        let source = RecipeSource::new(dir.path().to_owned())
            .with_urls(format!("{}/index", bad.url()), format!("{}/m/", bad.url()));
        assert!(source.fetch(456, &CancelToken::new()).is_err());
        assert_eq!(source.cached().unwrap().fetched_unix, 123);

        let mut malformed = mockito::Server::new();
        let _index = malformed
            .mock("GET", "/index")
            .with_status(200)
            .with_body(vec![0x5d, 0xff])
            .create();
        let source = RecipeSource::new(dir.path().to_owned()).with_urls(
            format!("{}/index", malformed.url()),
            format!("{}/m/", malformed.url()),
        );
        assert!(source.fetch(789, &CancelToken::new()).is_err());
        assert_eq!(source.cached().unwrap().fetched_unix, 123);

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            source.fetch(456, &cancelled),
            Err(BackendError::Cancelled)
        ));
        assert_eq!(source.cached().unwrap().fetched_unix, 123);
    }

    #[test]
    fn index_decoder_bounds_internal_memory_with_a_large_dictionary() {
        // The public index advertises a 16 MiB dictionary for a small payload.
        let mut valid = compressed(NAME);
        valid[1..5].copy_from_slice(&(16_u32 * 1024 * 1024).to_le_bytes());
        assert_eq!(decode_lzma(&valid, 4096).unwrap(), NAME.as_bytes());

        let mut oversized = compressed(&"x".repeat(4097));
        oversized[1..5].copy_from_slice(&(16_u32 * 1024 * 1024).to_le_bytes());
        let error = decode_lzma(&oversized, 4096).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("exceeded memory limit"));
        assert!(decode_lzma(&[0x5d, 0xff], 4096).is_err());
    }

    #[test]
    fn cache_rejects_bad_manifest_and_payload() {
        let dir = tempfile::tempdir().unwrap();
        let source = RecipeSource::new(dir.path().to_owned());
        let file = CacheFile {
            version: CACHE_VERSION,
            fetched_unix: 1,
            modified_unix: None,
            manifest: "../bad".into(),
            payload: BODY.into(),
        };
        fs::write(source.cache_path(), serde_json::to_vec(&file).unwrap()).unwrap();
        assert!(source.cached().is_none());
    }
}
