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
const MAX_CACHE_BYTES: u64 = 6 * MAX_EXPORT_BYTES as u64 * 2 + 4096;
const ART_EXPORT: &str = "ExportManifest.json";
const ARCANE_EXPORT: &str = "ExportRelicArcane_en.json";
const UPGRADE_EXPORT: &str = "ExportUpgrades_en.json";

#[derive(Serialize, Deserialize)]
struct Cache {
    version: u8,
    fetched_unix: u64,
    manifests: [String; 3],
    payloads: [String; 3],
    #[serde(default)]
    artwork: Option<ManifestPayload>,
    #[serde(default)]
    artwork_checked: bool,
    #[serde(default)]
    upgrades: Option<ManifestPayload>,
    #[serde(default)]
    upgrades_checked: bool,
    #[serde(default)]
    arcanes: Option<ManifestPayload>,
    #[serde(default)]
    arcanes_checked: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct ManifestPayload {
    manifest: String,
    payload: String,
}

impl Cache {
    fn apply(
        &self,
        index: &mut CatalogIndex,
        legacy_dir: Option<&std::path::Path>,
    ) -> Result<bool, BackendError> {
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
            .map_err(|_| BackendError::Unavailable("Invalid public item export".into()))?;
        let mut valid = [false; 3];
        if let Some(upgrades) = &self.upgrades
            && upgrades.payload.len() <= MAX_EXPORT_BYTES
            && riven::manifest_name(&upgrades.manifest, UPGRADE_EXPORT).as_deref()
                == Some(&upgrades.manifest)
        {
            valid[0] = index
                .merge_public_upgrades(upgrades.payload.as_bytes())
                .is_ok();
        }
        if let Some(arcanes) = &self.arcanes
            && arcanes.payload.len() <= MAX_EXPORT_BYTES
            && riven::manifest_name(&arcanes.manifest, ARCANE_EXPORT).as_deref()
                == Some(&arcanes.manifest)
        {
            valid[1] = index
                .merge_public_arcanes(arcanes.payload.as_bytes())
                .is_ok();
        }
        if !valid[1]
            && let Some(payload) = legacy_dir.and_then(crate::public_relics::cached_arcanes)
        {
            // Legacy data is useful offline but cannot certify the current manifest.
            let _ = index.merge_public_arcanes(payload.as_bytes());
        }
        if let Some(art) = &self.artwork
            && art.payload.len() <= MAX_EXPORT_BYTES
            && riven::manifest_name(&art.manifest, ART_EXPORT).as_deref() == Some(&art.manifest)
        {
            valid[2] = index.merge_public_artwork(art.payload.as_bytes()).is_ok();
        }
        Ok(valid.into_iter().all(|v| v))
    }
    fn read(&self, valid: bool) -> PublicCatalogRead {
        PublicCatalogRead {
            fetched_unix: self.fetched_unix,
            supplements_checked: valid
                && self.artwork_checked
                && self.upgrades_checked
                && self.arcanes_checked,
            coverage: self
                .manifests
                .iter()
                .map(|name| name.split('!').nth(1).unwrap_or(name))
                .chain(self.upgrades.iter().map(|upgrade| {
                    upgrade
                        .manifest
                        .split('!')
                        .nth(1)
                        .unwrap_or(&upgrade.manifest)
                }))
                .chain(self.arcanes.iter().map(|arcane| {
                    arcane
                        .manifest
                        .split('!')
                        .nth(1)
                        .unwrap_or(&arcane.manifest)
                }))
                .collect::<Vec<_>>()
                .join(" / "),
        }
    }
}

pub(crate) struct PublicCatalogRead {
    pub(crate) fetched_unix: u64,
    pub(crate) supplements_checked: bool,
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
        let valid = cache.apply(index, Some(&self.directory)).ok()?;
        Some(cache.read(valid))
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

    fn optional_payload(
        &self,
        http: &Http,
        text: &str,
        expected: &str,
        previous: Option<&ManifestPayload>,
        cancel: &CancelToken,
        validate: impl Fn(&mut CatalogIndex, &[u8]) -> bool,
    ) -> Option<ManifestPayload> {
        let manifest = riven::manifest_name(text, expected)?;
        if let Some(old) = previous
            && old.payload.len() <= MAX_EXPORT_BYTES
            && old.manifest == manifest
            && validate(&mut CatalogIndex::default(), old.payload.as_bytes())
        {
            return Some(old.clone());
        }
        let bytes = http
            .get(
                &format!("{}{manifest}", self.manifest),
                MAX_EXPORT_BYTES,
                cancel,
            )
            .ok()?;
        let payload = String::from_utf8(bytes).ok()?;
        validate(&mut CatalogIndex::default(), payload.as_bytes())
            .then_some(ManifestPayload { manifest, payload })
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
            .filter(|cache| cache.apply(&mut CatalogIndex::default(), None).is_ok());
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
        let upgrades = self.optional_payload(
            http,
            text,
            UPGRADE_EXPORT,
            previous.as_ref().and_then(|cache| cache.upgrades.as_ref()),
            cancel,
            |index, bytes| index.merge_public_upgrades(bytes).is_ok(),
        );
        let upgrades_checked = upgrades.is_some();
        let upgrades =
            upgrades.or_else(|| previous.as_ref().and_then(|cache| cache.upgrades.clone()));
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let arcanes = self.optional_payload(
            http,
            text,
            ARCANE_EXPORT,
            previous.as_ref().and_then(|cache| cache.arcanes.as_ref()),
            cancel,
            |index, bytes| index.merge_public_arcanes(bytes).is_ok(),
        );
        let arcanes_checked = arcanes.is_some();
        let arcanes = arcanes.or_else(|| previous.as_ref().and_then(|cache| cache.arcanes.clone()));
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let artwork = self.optional_payload(
            http,
            text,
            ART_EXPORT,
            previous.as_ref().and_then(|cache| cache.artwork.as_ref()),
            cancel,
            |index, bytes| index.merge_public_artwork(bytes).is_ok(),
        );
        let artwork_checked = artwork.is_some();
        let artwork = artwork.or_else(|| previous.as_ref().and_then(|cache| cache.artwork.clone()));
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let cache = Cache {
            version: 1,
            artwork,
            artwork_checked,
            arcanes,
            arcanes_checked,
            upgrades,
            upgrades_checked,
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
        let valid = cache.apply(index, Some(&self.directory))?;
        if let Ok(bytes) = serde_json::to_vec(&cache)
            && (fs::create_dir_all(&self.directory).is_err()
                || crate::regular_file::write_atomic(&self.path(), &bytes).is_err())
        {
            tracing::warn!("the public item cache could not be written");
        }
        Ok(cache.read(valid))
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
    fn upgrade_manifest_is_cached_and_restored_with_artwork() {
        let dir = tempfile::tempdir().unwrap();
        let old = serde_json::json!({"version":1, "fetched_unix":1, "manifests":NAMES, "payloads":BODIES, "artwork_checked":true});
        let mut server = mockito::Server::new();
        let source = PublicCatalogSource::new(dir.path().to_owned()).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
        std::fs::write(source.path(), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(
            !source
                .apply_cached(&mut CatalogIndex::default())
                .unwrap()
                .supplements_checked
        );
        let names = format!(
            "{}\nExportUpgrades_en.json!00_a\nExportRelicArcane_en.json!00_arc\nExportManifest.json!00_art",
            NAMES.join("\n")
        );
        let index_mock = server
            .mock("GET", "/index")
            .with_body(compressed(&names))
            .expect(2)
            .create();
        let upgrades = server.mock("GET", "/m/ExportUpgrades_en.json!00_a")
            .with_body(r#"{"ExportUpgrades":[{"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Test","name":"Test Mod","codexSecret":false,"fusionLimit":5,"type":"PRIMARY"}]}"#)
            .expect(1).create();
        let _arcanes = server.mock("GET", "/m/ExportRelicArcane_en.json!00_arc")
            .with_body(r#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/Test","name":"Arcane Test","levelStats":[{"stats":["test"]}]}]}"#)
            .expect(1).create();
        let _art = server.mock("GET", "/m/ExportManifest.json!00_art")
            .with_body(r#"{"Manifest":[{"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Test","textureLocation":"/Lotus/Icons/Test.jpg!00_a"}]}"#)
            .expect(1).create();
        for now in [2, 3] {
            let mut catalog = CatalogIndex::default();
            assert!(source.refresh(&mut catalog, &CancelToken::new(), now).1);
            let item = catalog.resolve("/Lotus/Upgrades/Mods/Rifle/Test").unwrap();
            assert_eq!(item.fusion_limit(), Some(5));
            assert!(item.image_name().unwrap().starts_with("deimg-"));
            assert_eq!(
                catalog
                    .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
                    .unwrap()
                    .name(),
                "Arcane Test"
            );
        }
        upgrades.assert();
        index_mock.assert();
        drop(index_mock);
        let changed_arcane = format!(
            "{}\nExportUpgrades_en.json!00_a\nExportRelicArcane_en.json!00_next\nExportManifest.json!00_art",
            NAMES.join("\n")
        );
        let failed_index = server
            .mock("GET", "/index")
            .with_body(compressed(&changed_arcane))
            .expect(1)
            .create();
        let invalid_arcane = server
            .mock("GET", "/m/ExportRelicArcane_en.json!00_next")
            .with_body("invalid")
            .expect(1)
            .create();
        let mut retained_arcane = CatalogIndex::default();
        let (read, ok) = source.refresh(&mut retained_arcane, &CancelToken::new(), 4);
        assert!(ok);
        assert!(!read.unwrap().supplements_checked);
        assert!(
            retained_arcane
                .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
                .is_some()
        );
        invalid_arcane.assert();
        failed_index.assert();
        drop(failed_index);
        let changed = format!(
            "{}\nExportUpgrades_en.json!00_b\nExportRelicArcane_en.json!00_arc\nExportManifest.json!00_art",
            NAMES.join("\n")
        );
        let failing_index = server
            .mock("GET", "/index")
            .with_body(compressed(&changed))
            .expect(1)
            .create();
        let failure = server
            .mock("GET", "/m/ExportUpgrades_en.json!00_b")
            .with_status(500)
            .expect(1)
            .create();
        let mut retained = CatalogIndex::default();
        assert!(source.refresh(&mut retained, &CancelToken::new(), 4).1);
        assert!(
            retained
                .resolve("/Lotus/Upgrades/Mods/Rifle/Test")
                .is_some()
        );
        assert!(
            !source
                .apply_cached(&mut CatalogIndex::default())
                .unwrap()
                .supplements_checked
        );
        failure.assert();
        failing_index.assert();
        drop(failure);
        drop(failing_index);
        let _index = server
            .mock("GET", "/index")
            .with_body(compressed(&changed))
            .expect(1)
            .create();
        let next = server.mock("GET", "/m/ExportUpgrades_en.json!00_b")
            .with_body(r#"{"ExportUpgrades":[{"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Next","name":"Next Mod","codexSecret":false,"fusionLimit":3,"type":"PRIMARY"}]}"#)
            .expect(1).create();
        let mut updated = CatalogIndex::default();
        let (read, success) = source.refresh(&mut updated, &CancelToken::new(), 5);
        assert!(success);
        assert!(read.unwrap().coverage.contains("00_b"));
        assert!(updated.resolve("/Lotus/Upgrades/Mods/Rifle/Next").is_some());
        assert!(updated.resolve("/Lotus/Upgrades/Mods/Rifle/Test").is_none());
        next.assert();
        let mut offline = CatalogIndex::default();
        assert!(
            source
                .apply_cached(&mut offline)
                .unwrap()
                .supplements_checked
        );
        assert!(offline.resolve("/Lotus/Upgrades/Mods/Rifle/Next").is_some());
        assert!(
            offline
                .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
                .is_some()
        );
    }

    #[test]
    fn missing_or_invalid_supplements_do_not_claim_freshness() {
        let base = serde_json::json!({"version":1, "fetched_unix":1, "manifests":NAMES, "payloads":BODIES,
            "artwork_checked":true, "upgrades_checked":true, "arcanes_checked":true,
            "artwork":{"manifest":"ExportManifest.json!00_a","payload":"{\"Manifest\":[{\"uniqueName\":\"/Lotus/Powersuits/New\",\"textureLocation\":\"/Lotus/Icons/New.png!00_a\"}]}"},
            "upgrades":{"manifest":"ExportUpgrades_en.json!00_a","payload":"{\"ExportUpgrades\":[{\"uniqueName\":\"/Lotus/Upgrades/Mods/Future\",\"name\":\"Future\"}]}"},
            "arcanes":{"manifest":"ExportRelicArcane_en.json!00_a","payload":"invalid"}});
        let cache: Cache = serde_json::from_value(base.clone()).unwrap();
        assert!(
            !cache
                .read(cache.apply(&mut CatalogIndex::default(), None).unwrap())
                .supplements_checked
        );
        let mut missing = base.clone();
        missing["arcanes"] = serde_json::Value::Null;
        let cache: Cache = serde_json::from_value(missing).unwrap();
        assert!(
            !cache
                .read(cache.apply(&mut CatalogIndex::default(), None).unwrap())
                .supplements_checked
        );
        let mut wrong = base;
        wrong["arcanes"]["manifest"] = "ExportOther_en.json!00_a".into();
        wrong["arcanes"]["payload"] = r#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Future","name":"Future","levelStats":[{}]}]}"#.into();
        let cache: Cache = serde_json::from_value(wrong).unwrap();
        assert!(
            !cache
                .read(cache.apply(&mut CatalogIndex::default(), None).unwrap())
                .supplements_checked
        );
    }

    #[test]
    fn old_relic_cache_recovers_arcanes_offline_and_retries_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let source = PublicCatalogSource::new(dir.path().to_owned());
        let old = serde_json::json!({"version":1, "fetched_unix":1, "manifests":NAMES, "payloads":BODIES,
            "artwork":{"manifest":"ExportManifest.json!00_art","payload":r#"{"Manifest":[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/Test","textureLocation":"/Lotus/Icons/Test.png!00_a"}]}"#}});
        std::fs::write(source.path(), serde_json::to_vec(&old).unwrap()).unwrap();
        let relics = serde_json::json!({"manifests":["ExportRelicArcane_en.json!00_a"],
            "payloads":[r#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/Test","name":"Arcane Test","levelStats":[{}]}]}"#]});
        std::fs::write(
            dir.path().join("public-relic-exports.json"),
            serde_json::to_vec(&relics).unwrap(),
        )
        .unwrap();
        let mut catalog = CatalogIndex::default();
        let read = source.apply_cached(&mut catalog).unwrap();
        assert!(!read.supplements_checked);
        let arcane = catalog
            .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
            .unwrap();
        assert_eq!(arcane.name(), "Arcane Test");
        assert!(arcane.image_name().is_some());
        let mut server = mockito::Server::new();
        let _index = server
            .mock("GET", "/index")
            .with_body(compressed(&format!(
                "{}\nExportRelicArcane_en.json!00_b",
                NAMES.join("\n")
            )))
            .create();
        let _failed = server
            .mock("GET", "/m/ExportRelicArcane_en.json!00_b")
            .with_status(500)
            .create();
        let source = source.with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
        let mut recovered = CatalogIndex::default();
        let (read, ok) = source.refresh(&mut recovered, &CancelToken::new(), 2);
        assert!(ok);
        assert!(!read.unwrap().supplements_checked);
        assert!(
            recovered
                .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
                .unwrap()
                .image_name()
                .is_some()
        );
        let mut invalid = relics;
        invalid["manifests"][0] = "ExportOther_en.json!00_a".into();
        std::fs::write(
            dir.path().join("public-relic-exports.json"),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .unwrap();
        let mut rejected = CatalogIndex::default();
        assert!(
            !source
                .apply_cached(&mut rejected)
                .unwrap()
                .supplements_checked
        );
        assert!(
            rejected
                .resolve("/Lotus/Upgrades/CosmeticEnhancers/Utility/Test")
                .is_none()
        );
    }

    #[test]
    fn old_cache_enriches_and_reuses_official_artwork() {
        let dir = tempfile::tempdir().unwrap();
        let source = PublicCatalogSource::new(dir.path().to_owned());
        let old = serde_json::json!({"version":1, "fetched_unix":1, "manifests":NAMES, "payloads":BODIES});
        std::fs::write(source.path(), serde_json::to_vec(&old).unwrap()).unwrap();
        let mut offline = CatalogIndex::default();
        assert!(source.apply_cached(&mut offline).is_some());
        assert!(
            offline
                .resolve("/Lotus/Powersuits/New")
                .unwrap()
                .image_name()
                .is_none()
        );
        let mut server = mockito::Server::new();
        let names = format!("{}\nExportManifest.json!00_art", NAMES.join("\n"));
        let _index = server
            .mock("GET", "/index")
            .with_body(compressed(&names))
            .expect(2)
            .create();
        let art = server.mock("GET", "/m/ExportManifest.json!00_art")
            .with_body(r#"{"Manifest":[{"uniqueName":"/Lotus/Powersuits/New","textureLocation":"/Lotus/Icons/New.png!00_a+b"}]}"#)
            .expect(1).create();
        let source = source.with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
        for now in [2, 3] {
            let mut catalog = CatalogIndex::default();
            assert!(source.refresh(&mut catalog, &CancelToken::new(), now).1);
            let name = catalog
                .resolve("/Lotus/Powersuits/New")
                .unwrap()
                .image_name()
                .unwrap();
            assert!(name.starts_with("deimg-"));
        }
        art.assert();
        let mut restored = CatalogIndex::default();
        assert!(source.apply_cached(&mut restored).is_some());
        assert!(
            restored
                .resolve("/Lotus/Powersuits/New")
                .unwrap()
                .image_name()
                .is_some()
        );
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
