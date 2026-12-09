//! Cached equipment and resource names from Digital Extremes' public export.

use std::{fs, path::PathBuf};

use runtime::{BackendError, CancelToken};
use serde::{Deserialize, Serialize};
use warframe_acquisition::CatalogIndex;

use crate::rivens::{Http, INDEX_MAX_COMPRESSED, INDEX_MAX_DECODED, decode_lzma};

const EXPORTS: [&str; 3] = [
    "ExportWarframes_en.json",
    "ExportWeapons_en.json",
    "ExportResources_en.json",
];
const MAX_EXPORT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 3 * MAX_EXPORT_BYTES as u64 * 2 + 4096;

#[derive(Serialize, Deserialize)]
struct Cache {
    version: u8,
    fetched_unix: u64,
    manifests: [String; 3],
    payloads: [String; 3],
}

impl Cache {
    fn apply(&self, index: &mut CatalogIndex) -> Result<(), BackendError> {
        if self.version != 1
            || self
                .payloads
                .iter()
                .any(|payload| payload.len() > MAX_EXPORT_BYTES)
        {
            return Err(BackendError::Unavailable(
                "Invalid public item cache".into(),
            ));
        }
        for (manifest, expected) in self.manifests.iter().zip(EXPORTS) {
            if riven::manifest_name(manifest, expected).as_deref() != Some(manifest.as_str()) {
                return Err(BackendError::Unavailable(
                    "Invalid public item manifest".into(),
                ));
            }
        }
        index
            .merge_public_exports(
                self.payloads[0].as_bytes(),
                self.payloads[1].as_bytes(),
                self.payloads[2].as_bytes(),
            )
            .map_err(|_| BackendError::Unavailable("Invalid public item export".into()))
    }
    fn read(&self) -> PublicCatalogRead {
        PublicCatalogRead {
            fetched_unix: self.fetched_unix,
            coverage: self
                .manifests
                .iter()
                .map(|name| name.split('!').nth(1).unwrap_or(name))
                .collect::<Vec<_>>()
                .join(" / "),
        }
    }
}

pub(crate) struct PublicCatalogRead {
    pub(crate) fetched_unix: u64,
    pub(crate) coverage: String,
}

pub(crate) struct PublicCatalogSource {
    directory: PathBuf,
    index: String,
    manifest: String,
    http: Option<Http>,
}

impl PublicCatalogSource {
    pub(crate) fn new(directory: PathBuf) -> Self {
        let endpoints = crate::rivens::Endpoints::default();
        Self {
            directory,
            index: endpoints.index,
            manifest: endpoints.manifest,
            http: Http::export_only(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_urls(mut self, index: String, manifest: String) -> Self {
        self.index = index;
        self.manifest = manifest;
        self
    }

    fn path(&self) -> PathBuf {
        self.directory.join("public-equipment.json")
    }

    pub(crate) fn apply_cached(&self, index: &mut CatalogIndex) -> Option<PublicCatalogRead> {
        let cache = crate::regular_file::read_json::<Cache>(&self.path(), MAX_CACHE_BYTES)?;
        cache.apply(index).ok()?;
        Some(cache.read())
    }

    pub(crate) fn refresh(
        &self,
        index: &mut CatalogIndex,
        cancel: &CancelToken,
        now_unix: u64,
    ) -> (Option<PublicCatalogRead>, bool) {
        match self.fetch(index, cancel, now_unix) {
            Ok(read) => (Some(read), true),
            Err(_) if !cancel.is_cancelled() => (self.apply_cached(index), false),
            Err(_) => (None, false),
        }
    }

    pub(crate) fn fetch(
        &self,
        index: &mut CatalogIndex,
        cancel: &CancelToken,
        now_unix: u64,
    ) -> Result<PublicCatalogRead, BackendError> {
        let http = self
            .http
            .as_ref()
            .ok_or_else(|| BackendError::Unavailable("Public item data unavailable".into()))?;
        let compressed = http
            .get(&self.index, INDEX_MAX_COMPRESSED, cancel)
            .map_err(|error| error.into_backend())?;
        let decoded = decode_lzma(&compressed, INDEX_MAX_DECODED)
            .map_err(|_| BackendError::Unavailable("Invalid public export index".into()))?;
        let text = std::str::from_utf8(&decoded)
            .map_err(|_| BackendError::Unavailable("Invalid public export index".into()))?;
        let manifests = EXPORTS
            .iter()
            .map(|name| {
                riven::manifest_name(text, name).ok_or_else(|| {
                    BackendError::Unavailable("Public item export is missing".into())
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let previous = crate::regular_file::read_json::<Cache>(&self.path(), MAX_CACHE_BYTES)
            .filter(|cache| cache.apply(&mut CatalogIndex::default()).is_ok());
        let mut payloads = Vec::new();
        for (position, manifest) in manifests.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(BackendError::Cancelled);
            }
            if let Some(cache) = previous.as_ref()
                && cache.manifests[position] == *manifest
            {
                payloads.push(cache.payloads[position].clone());
            } else {
                let bytes = http
                    .get(
                        &format!("{}{manifest}", self.manifest),
                        MAX_EXPORT_BYTES,
                        cancel,
                    )
                    .map_err(|error| error.into_backend())?;
                payloads.push(
                    String::from_utf8(bytes).map_err(|_| {
                        BackendError::Unavailable("Invalid public item export".into())
                    })?,
                );
            }
        }
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let cache = Cache {
            version: 1,
            fetched_unix: previous.as_ref().map_or(now_unix, |cache| {
                now_unix.max(cache.fetched_unix.saturating_add(1))
            }),
            manifests: manifests
                .try_into()
                .map_err(|_| BackendError::Unavailable("Invalid public item manifest".into()))?,
            payloads: payloads
                .try_into()
                .map_err(|_| BackendError::Unavailable("Invalid public item export".into()))?,
        };
        cache.apply(index)?;
        if let Ok(bytes) = serde_json::to_vec(&cache)
            && (fs::create_dir_all(&self.directory).is_err()
                || crate::regular_file::write_atomic(&self.path(), &bytes).is_err())
        {
            tracing::warn!("the public item cache could not be written");
        }
        Ok(cache.read())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 3] = [
        "ExportWarframes_en.json!00_a",
        "ExportWeapons_en.json!00_b",
        "ExportResources_en.json!00_c",
    ];
    const BODIES: [&str; 3] = [
        r#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/New","name":"New","productCategory":"Suits"}]}"#,
        r#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/New","name":"New Weapon","productCategory":"LongGuns"}]}"#,
        r#"{"ExportResources":[{"uniqueName":"/Lotus/Items/New","name":"New Resource"}]}"#,
    ];

    fn compressed(text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        lzma_rs::lzma_compress(&mut std::io::BufReader::new(text.as_bytes()), &mut bytes).unwrap();
        bytes
    }

    #[test]
    fn reports_applied_coverage_when_cache_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let _index = server
            .mock("GET", "/index")
            .with_body(compressed(&NAMES.join("\n")))
            .create();
        let _exports: Vec<_> = NAMES
            .iter()
            .zip(BODIES)
            .map(|(name, body)| {
                server
                    .mock("GET", format!("/m/{name}").as_str())
                    .with_body(body)
                    .create()
            })
            .collect();
        let source = PublicCatalogSource::new(dir.path().to_owned()).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
        std::fs::create_dir(source.path()).unwrap();
        let mut index = CatalogIndex::default();
        let read = source.fetch(&mut index, &CancelToken::new(), 100).unwrap();
        assert_eq!(read.coverage, "00_a / 00_b / 00_c");
        assert!(index.resolve("/Lotus/Powersuits/New").is_some());
        assert!(source.apply_cached(&mut CatalogIndex::default()).is_none());
    }

    #[test]
    fn new_weapon_is_published_and_restored_across_manifest_generations() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let index = server
            .mock("GET", "/index")
            .with_body(compressed(&NAMES.join("\n")))
            .expect(1)
            .create();
        let exports: Vec<_> = NAMES
            .iter()
            .zip(BODIES)
            .map(|(name, body)| {
                server
                    .mock("GET", format!("/m/{name}").as_str())
                    .with_body(body)
                    .expect(1)
                    .create()
            })
            .collect();
        let source = PublicCatalogSource::new(dir.path().to_owned()).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
        let mut first = CatalogIndex::default();
        assert!(source.refresh(&mut first, &CancelToken::new(), 100).1);
        assert!(first.resolve("/Lotus/Weapons/Future").is_none());
        index.assert();
        drop(index);

        let names = [NAMES[0], "ExportWeapons_en.json!00_next", NAMES[2]];
        let index = server
            .mock("GET", "/index")
            .with_body(compressed(&names.join("\n")))
            .expect(1)
            .create();
        let weapons = server.mock("GET", format!("/m/{}", names[1]).as_str())
            .with_body(r#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/Future","name":"Future Weapon","productCategory":"LongGuns"}]}"#)
            .expect(1).create();
        let mut second = CatalogIndex::default();
        let (read, success) = source.refresh(&mut second, &CancelToken::new(), 101);
        assert!(success);
        assert_eq!(read.unwrap().coverage, "00_a / 00_next / 00_c");
        assert!(
            second
                .resolve("/Lotus/Weapons/Future")
                .unwrap()
                .masterable()
        );
        let mut offline = CatalogIndex::default();
        assert!(source.apply_cached(&mut offline).is_some());
        assert!(offline.resolve("/Lotus/Weapons/Future").is_some());
        index.assert();
        weapons.assert();
        drop(index);
        for export in exports {
            export.assert();
        }

        let invalid_names = [NAMES[0], "ExportWeapons_en.json!00_invalid", NAMES[2]];
        let _index = server
            .mock("GET", "/index")
            .with_body(compressed(&invalid_names.join("\n")))
            .expect(1)
            .create();
        let _invalid = server
            .mock("GET", format!("/m/{}", invalid_names[1]).as_str())
            .with_body(r#"{"ExportWeapons":[]}"#)
            .expect(1)
            .create();
        let mut retained = CatalogIndex::default();
        let (read, success) = source.refresh(&mut retained, &CancelToken::new(), 102);
        assert!(!success);
        assert_eq!(read.unwrap().coverage, "00_a / 00_next / 00_c");
        assert!(retained.resolve("/Lotus/Weapons/Future").is_some());
        let mut restored = CatalogIndex::default();
        assert_eq!(
            source.apply_cached(&mut restored).unwrap().coverage,
            "00_a / 00_next / 00_c"
        );
        assert!(restored.resolve("/Lotus/Weapons/Future").is_some());
    }

    #[test]
    fn reuses_unchanged_manifests_and_keeps_last_good_generation() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let index = server
            .mock("GET", "/index")
            .with_status(200)
            .with_body(compressed(&NAMES.join("\n")))
            .expect(2)
            .create();
        let exports: Vec<_> = NAMES
            .iter()
            .zip(BODIES)
            .map(|(name, body)| {
                server
                    .mock("GET", format!("/m/{name}").as_str())
                    .with_status(200)
                    .with_body(body)
                    .expect(1)
                    .create()
            })
            .collect();
        let mut source = PublicCatalogSource::new(dir.path().to_owned());
        source.index = format!("{}/index", server.url());
        source.manifest = format!("{}/m/", server.url());
        let mut first = CatalogIndex::default();
        assert!(source.refresh(&mut first, &CancelToken::new(), 100).1);
        assert!(first.resolve("/Lotus/Powersuits/New").unwrap().masterable());
        let mut second = CatalogIndex::default();
        assert!(source.refresh(&mut second, &CancelToken::new(), 101).1);
        index.assert();
        for export in exports {
            export.assert();
        }
        let mut offline = CatalogIndex::default();
        assert!(source.apply_cached(&mut offline).is_some());
        assert_eq!(
            offline.component_name("/Lotus/Items/New"),
            Some("New Resource")
        );
        source.index = format!("{}/missing", server.url());
        let mut fallback = CatalogIndex::default();
        assert!(!source.refresh(&mut fallback, &CancelToken::new(), 102).1);
        assert!(fallback.resolve("/Lotus/Weapons/New").is_some());
    }
}
