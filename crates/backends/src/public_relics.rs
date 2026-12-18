//! Public relic projections resolved against DE's item and recipe exports.
mod auxiliary;
mod merge;
mod probabilities;
use merge::merge;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;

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

/// Recover the Arcane export already saved by older releases.
pub(crate) fn cached_arcanes(directory: &std::path::Path) -> Option<String> {
    const NAME: &str = "ExportRelicArcane_en.json";
    let cache = crate::regular_file::read_json::<ExportCache>(
        &directory.join("public-relic-exports.json"),
        200 * 1024 * 1024,
    )?;
    let (manifest, payload) = cache.manifests.first().zip(cache.payloads.first())?;
    if payload.len() > 16 * 1024 * 1024
        || riven::manifest_name(manifest, NAME).as_deref() != Some(manifest.as_str())
    {
        return None;
    }
    Some(payload.clone())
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
    fn open_cancellable(&self, cancel: &CancelToken) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        self.fetch_inner(cancel)
            .map(|body| Box::new(std::io::Cursor::new(body)) as Box<dyn Read + Send>)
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
            "ExportCustoms",
        ];
        let cache_path = self.directory.join("public-relic-exports.json");
        let cached = reuse_cache
            .then(|| crate::regular_file::read_json::<ExportCache>(&cache_path, 200 * 1024 * 1024))
            .flatten();
        let mut reused = false;
        let mut exports = Vec::new();
        let mut manifests = Vec::new();
        let mut partial_names = false;
        for (position, name) in names.into_iter().enumerate() {
            let manifest = riven::manifest_name(index, &format!("{name}_en.json"));
            let prior = cached.as_ref().and_then(|cache| {
                Some((
                    cache.manifests.get(position)?,
                    cache.payloads.get(position)?,
                ))
            });
            let matching = prior.filter(|(old, _)| Some(old.as_str()) == manifest.as_deref());
            let fetched = if let Some((_, payload)) = matching {
                reused = true;
                Some(payload.as_bytes().to_vec())
            } else if let Some(manifest) = &manifest {
                self.http
                    .get(
                        &format!("{}{manifest}", endpoints.manifest),
                        16 * 1024 * 1024,
                        cancel,
                    )
                    .ok()
            } else {
                None
            };
            if cancel.is_cancelled() {
                return Err(CatalogFetch::Unavailable);
            }
            if position >= 5 {
                let (bytes, source_manifest, partial) = optional_export(
                    name,
                    manifest.as_deref(),
                    fetched.as_deref(),
                    prior.map(|(manifest, payload)| (manifest.as_str(), payload.as_str())),
                );
                partial_names |= partial;
                manifests.push(source_manifest);
                exports.push(bytes);
            } else {
                manifests.push(manifest.ok_or(CatalogFetch::Unavailable)?);
                exports.push(fetched.ok_or(CatalogFetch::Unavailable)?);
            }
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
        let coverage = if partial_names {
            format!("{coverage} · optional names incomplete")
        } else {
            coverage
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

fn optional_export(
    name: &str,
    manifest: Option<&str>,
    fetched: Option<&[u8]>,
    prior: Option<(&str, &str)>,
) -> (Vec<u8>, String, bool) {
    let valid = |bytes: &[u8]| auxiliary::read_rows(bytes, name, |_| {}).is_ok();
    if let Some(bytes) = fetched.filter(|bytes| valid(bytes)) {
        return (
            bytes.to_vec(),
            manifest.unwrap_or_default().to_owned(),
            false,
        );
    }
    if let Some((old_manifest, payload)) = prior.filter(|(_, payload)| valid(payload.as_bytes())) {
        return (payload.as_bytes().to_vec(), old_manifest.to_owned(), true);
    }
    (
        format!("{{\"{name}\":[]}}").into_bytes(),
        String::new(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_exports_fall_back_to_valid_cached_data_or_empty() {
        let cached = r#"{"ExportSentinels":[{"name":"A"}]}"#;
        let (bytes, revision, partial) =
            optional_export("ExportSentinels", Some("new"), None, Some(("old", cached)));
        assert_eq!(bytes, cached.as_bytes());
        assert_eq!(revision, "old");
        assert!(partial);
        let (bytes, revision, partial) =
            optional_export("ExportSentinels", Some("new"), Some(b"broken"), None);
        assert_eq!(bytes, br#"{"ExportSentinels":[]}"#);
        assert_eq!(revision, "");
        assert!(partial);
        let too_long = format!(
            r#"{{"ExportSentinels":[{{"name":"{}"}}]}}"#,
            "a".repeat(4097)
        );
        let (bytes, revision, partial) = optional_export(
            "ExportSentinels",
            Some("new"),
            Some(too_long.as_bytes()),
            Some(("old", cached)),
        );
        assert_eq!(bytes, cached.as_bytes());
        assert_eq!(revision, "old");
        assert!(partial);
        let (_, revision, partial) =
            optional_export("ExportSentinels", None, None, Some(("old", &too_long)));
        assert_eq!(revision, "");
        assert!(partial);
    }
}
