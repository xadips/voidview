//! Official mission names used to resolve worldstate nodes added after the bundled table.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use runtime::CancelToken;
use serde::{Deserialize, Serialize};
use warframe_worldstate::Worldstate;

use crate::rivens::{Endpoints, Http, INDEX_MAX_COMPRESSED, INDEX_MAX_DECODED, decode_lzma};

const EXPORT: &str = "ExportRegions_en.json";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const REFRESH_SECONDS: u64 = 6 * 60 * 60;
const RETRY_SECONDS: u64 = 5 * 60;

#[derive(Clone, Deserialize, Serialize)]
struct Region {
    name: String,
    #[serde(rename = "systemName")]
    system_name: String,
    #[serde(default, rename = "factionIndex")]
    faction_index: Option<u32>,
}

#[derive(Deserialize)]
struct Export {
    #[serde(rename = "ExportRegions")]
    regions: Vec<RawRegion>,
}

#[derive(Deserialize)]
struct RawRegion {
    #[serde(rename = "uniqueName")]
    id: String,
    #[serde(flatten)]
    region: Region,
}

#[derive(Clone, Deserialize, Serialize)]
struct Cache {
    version: u8,
    checked: u64,
    manifest: String,
    nodes: HashMap<String, Region>,
}

impl Cache {
    fn valid(&self) -> bool {
        self.version == 1
            && !self.nodes.is_empty()
            && self.nodes.len() <= 20_000
            && riven::manifest_name(&self.manifest, EXPORT).as_deref() == Some(&self.manifest)
            && self.nodes.iter().all(|(id, region)| {
                !id.is_empty()
                    && id.len() <= 128
                    && !region.name.trim().is_empty()
                    && region.name.len() <= 256
                    && !region.system_name.trim().is_empty()
                    && region.system_name.len() <= 256
            })
    }
}

#[derive(Default)]
struct State {
    cache: Option<Cache>,
    next_attempt: u64,
}

pub(super) struct Regions {
    directory: Option<PathBuf>,
    endpoints: Endpoints,
    http: Option<Http>,
    state: Mutex<State>,
}

impl Regions {
    pub(super) fn new(online: bool) -> Self {
        Self {
            directory: None,
            endpoints: Endpoints::default(),
            http: online
                .then(|| Http::export_only_with_timeout(Duration::from_secs(5)))
                .flatten(),
            state: Mutex::new(State::default()),
        }
    }

    pub(super) fn with_cache(mut self, directory: PathBuf) -> Self {
        self.state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .cache = crate::regular_file::read_json::<Cache>(
            &directory.join("regions.json"),
            (MAX_BYTES * 2) as u64,
        )
        .filter(Cache::valid);
        self.directory = Some(directory);
        self
    }

    pub(super) fn refresh(&self) {
        let Some(http) = &self.http else { return };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let previous = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if now < state.next_attempt
                || state.cache.as_ref().is_some_and(|cache| {
                    now >= cache.checked && now - cache.checked < REFRESH_SECONDS
                })
            {
                return;
            }
            state.next_attempt = now.saturating_add(RETRY_SECONDS);
            state.cache.clone()
        };
        let cancel = CancelToken::new();
        let result = (|| {
            let compressed = http
                .get(&self.endpoints.index, INDEX_MAX_COMPRESSED, &cancel)
                .ok()?;
            let decoded = decode_lzma(&compressed, INDEX_MAX_DECODED).ok()?;
            let index = std::str::from_utf8(&decoded).ok()?;
            let manifest = riven::manifest_name(index, EXPORT)?;
            let nodes = if let Some(cache) = previous.filter(|cache| cache.manifest == manifest) {
                cache.nodes
            } else {
                let bytes = http
                    .get(
                        &format!("{}{manifest}", self.endpoints.manifest),
                        MAX_BYTES,
                        &cancel,
                    )
                    .ok()?;
                let export: Export = serde_json::from_slice(&bytes).ok()?;
                export
                    .regions
                    .into_iter()
                    .map(|row| (row.id, row.region))
                    .collect()
            };
            let cache = Cache {
                version: 1,
                checked: now,
                manifest,
                nodes,
            };
            cache.valid().then_some(cache)
        })();
        if let Some(cache) = result {
            if let Some(directory) = &self.directory
                && let Ok(bytes) = serde_json::to_vec(&cache)
                && bytes.len() <= MAX_BYTES * 2
                && let Some(_lock) = super::cache_lock(directory)
            {
                let _ = crate::regular_file::write_atomic(&directory.join("regions.json"), &bytes);
            }
            self.state.lock().unwrap_or_else(|e| e.into_inner()).cache = Some(cache);
        }
    }

    pub(super) fn enrich(&self, worldstate: &mut Worldstate) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(cache) = &state.cache else { return };
        for fissure in &mut worldstate.fissures {
            if let Some(region) = cache.nodes.get(&fissure.node) {
                fissure.node = format!(
                    "{} ({})",
                    display(&region.name),
                    display(&region.system_name)
                );
                if fissure.enemy.is_empty() {
                    fissure.enemy = match region.faction_index {
                        Some(10) => "Sump Dazannah",
                        Some(11) => "Hunra",
                        _ => "",
                    }
                    .to_owned();
                }
            }
        }
    }
}

fn display(value: &str) -> String {
    let value = value.trim();
    if value.chars().any(char::is_lowercase) {
        value.to_owned()
    } else {
        warframe_worldstate::names::humanize(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warframe_worldstate::{Fissure, Window};

    const MANIFEST: &str = "ExportRegions_en.json!00_test";
    const EXPORT_BODY: &str = r#"{"ExportRegions":[
        {"uniqueName":"TauNode104","name":"VOID CASCADE","systemName":"FORNAX","factionIndex":11},
        {"uniqueName":"TauNode124","name":"SURVIVAL","systemName":"FORNAX","factionIndex":11},
        {"uniqueName":"TauNode155","name":"Coral","systemName":"Perita","factionIndex":10},
        {"uniqueName":"TauNode156","name":"Basalt","systemName":"Perita","factionIndex":10}
    ]}"#;

    fn fissure(node: &str) -> Fissure {
        Fissure {
            window: Window {
                activation_ms: 0,
                expiry_ms: 1,
            },
            node: node.into(),
            mission_type: "Survival".into(),
            enemy: String::new(),
            tier: "Omnia".into(),
            tier_num: 6,
            hard: false,
            storm: false,
        }
    }

    #[test]
    fn official_regions_refresh_and_survive_offline_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let mut index = Vec::new();
        lzma_rs::lzma_compress(
            &mut std::io::BufReader::new(MANIFEST.as_bytes()),
            &mut index,
        )
        .unwrap();
        let index_mock = server
            .mock("GET", "/index")
            .with_body(index)
            .expect(1)
            .create();
        let export_mock = server
            .mock("GET", format!("/m/{MANIFEST}").as_str())
            .with_body(EXPORT_BODY)
            .expect(1)
            .create();
        let mut source = Regions::new(true).with_cache(dir.path().to_owned());
        source.endpoints.index = format!("{}/index", server.url());
        source.endpoints.manifest = format!("{}/m/", server.url());
        source.refresh();
        source.refresh(); // Fresh cache does not make another request.
        index_mock.assert();
        export_mock.assert();

        let offline = Regions::new(false).with_cache(dir.path().to_owned());
        let mut world = Worldstate {
            fissures: [
                "TauNode104",
                "TauNode124",
                "TauNode155",
                "TauNode156",
                "Oro (Earth)",
                "TauNode999",
            ]
            .into_iter()
            .map(fissure)
            .collect(),
            ..Worldstate::default()
        };
        offline.enrich(&mut world);
        assert_eq!(
            world
                .fissures
                .iter()
                .map(|f| f.node.as_str())
                .collect::<Vec<_>>(),
            [
                "Void Cascade (Fornax)",
                "Survival (Fornax)",
                "Coral (Perita)",
                "Basalt (Perita)",
                "Oro (Earth)",
                "TauNode999"
            ]
        );
        assert_eq!(world.fissures[1].enemy, "Hunra");
        assert_eq!(world.fissures[3].enemy, "Sump Dazannah");
        assert_eq!(world.fissures[1].tier, "Omnia");

        // An expired cache survives a failed refresh, and retries are rate limited.
        drop(index_mock);
        drop(export_mock);
        let failed = server
            .mock("GET", "/index")
            .with_status(503)
            .expect(1)
            .create();
        {
            let mut state = source.state.lock().unwrap();
            state.cache.as_mut().unwrap().checked = 1;
            state.next_attempt = 0;
        }
        source.refresh();
        source.refresh();
        failed.assert();
        let mut world = Worldstate {
            fissures: vec![fissure("TauNode156")],
            ..Worldstate::default()
        };
        source.enrich(&mut world);
        assert_eq!(world.fissures[0].node, "Basalt (Perita)");
    }
}
