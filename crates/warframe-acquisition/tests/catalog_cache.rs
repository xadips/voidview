use std::{
    cell::Cell,
    fs,
    io::{self, Read},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::tempdir;
use warframe_acquisition::{
    CatalogCache, CatalogCacheError, CatalogFetch, CatalogLoadSource, CatalogSource,
    RelicCatalogCache, RelicCatalogSource, WFCD_ALL_JSON_URL,
};

const VALID: &[u8] = br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe","category":"Warframes","masterable":true}]"#;
const VALID_RELICS: &[u8] = br#"[{"uniqueName":"/Lotus/Types/Game/Projections/TestABronze","rewards":[{"item":{"name":"Forma Blueprint"}}]}]"#;

#[test]
fn item_catalog_uses_the_supported_aggregate_endpoint() {
    assert_eq!(WFCD_ALL_JSON_URL, "https://api.warframestat.us/items");
}

struct Source {
    result: Result<Vec<u8>, CatalogFetch>,
    calls: Cell<usize>,
}
impl CatalogSource for Source {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        self.calls.set(self.calls.get() + 1);
        self.result.clone()
    }
}

impl RelicCatalogSource for Source {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        CatalogSource::fetch(self)
    }
}

#[test]
fn relic_catalog_has_an_independent_atomic_cache_generation() {
    let dir = tempdir().unwrap();
    let cache = RelicCatalogCache::new(dir.path().join("catalog"));
    let loaded = cache
        .load(
            &Source {
                result: Ok(VALID_RELICS.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();

    assert_eq!(loaded.source(), CatalogLoadSource::Network);
    assert_eq!(loaded.fetched_unix(), 100);
    assert!(dir.path().join("catalog/relic-generation.json").is_file());

    let stale = cache
        .load(
            &Source {
                result: Err(CatalogFetch::Unavailable),
                calls: Cell::new(0),
            },
            200,
        )
        .unwrap();
    assert_eq!(stale.source(), CatalogLoadSource::StaleCache);
    assert_eq!(stale.fetched_unix(), 100);
}

#[test]
fn valid_download_is_atomically_cached_with_freshness_metadata() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    let loaded = cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    assert_eq!(loaded.source(), CatalogLoadSource::Network);
    assert_eq!(loaded.fetched_unix(), 100);
    assert!(
        loaded
            .index()
            .resolve("/Lotus/Powersuits/Test/Test")
            .is_some()
    );
    assert!(dir.path().join("catalog/catalog-generation.json").is_file());
}

#[test]
fn moving_relic_tables_survive_fresh_load_and_old_projection_rebuild() {
    const PATH: &str = "/Lotus/Types/Game/Projections/TestBronze";
    let source = Source {
        result: Ok(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Axi C12 Intact","type":"Relic","rewards":[
            {"chance":100,"item":{"name":"Test Prime Blueprint"}}]},
          {"uniqueName":"/Lotus/Types/Game/Other","name":"Other","rewards":"unexpected unrelated data"}
        ]"#.to_vec()),
        calls: Cell::new(0),
    };
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path());
    let loaded = cache.load(&source, 100).unwrap();
    let table = &loaded.index().relic_tables(PATH)[0];
    assert_eq!(table.name, "Axi C12 Intact");
    assert_eq!(table.rewards[0].name, "Test Prime Blueprint");
    assert_eq!(table.rewards[0].chance_percent, Some(100.0));
    let projection = dir.path().join("catalog-projection.bin");
    let mut old = fs::read(&projection).unwrap();
    let fresh_header = old[..8].to_vec();
    assert_eq!(fresh_header, b"VVCAT005");
    old[..8].copy_from_slice(b"VVCAT004");
    fs::write(&projection, old).unwrap();
    let rebuilt = cache.load_cached().unwrap();
    assert_eq!(
        rebuilt.index().relic_tables(PATH)[0].rewards[0].name,
        "Test Prime Blueprint"
    );
    assert_eq!(&fs::read(projection).unwrap()[..8], fresh_header);
}

#[test]
fn malformed_relic_table_does_not_invalidate_item_catalogue() {
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/TestBronze","name":"Lith A1 Intact","rewards":[{"item":{}}]},
      {"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe"}
    ]"#).unwrap();
    assert!(
        catalog
            .relic_tables("/Lotus/Types/Game/Projections/TestBronze")
            .is_empty()
    );
    assert!(catalog.resolve("/Lotus/Powersuits/Test/Test").is_some());
}

#[test]
fn stale_complete_cache_is_used_when_network_fails() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let loaded = cache
        .load(
            &Source {
                result: Err(CatalogFetch::Unavailable),
                calls: Cell::new(0),
            },
            200,
        )
        .unwrap();
    assert_eq!(loaded.source(), CatalogLoadSource::StaleCache);
    assert_eq!(loaded.fetched_unix(), 100);
}

#[test]
fn invalid_download_never_replaces_the_last_complete_catalog() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let loaded = cache
        .load(
            &Source {
                result: Ok(b"not json".to_vec()),
                calls: Cell::new(0),
            },
            200,
        )
        .unwrap();
    assert_eq!(loaded.source(), CatalogLoadSource::StaleCache);
    assert!(
        loaded
            .index()
            .resolve("/Lotus/Powersuits/Test/Test")
            .is_some()
    );
}

#[derive(Clone)]
struct StreamingSource {
    bytes: &'static [u8],
    fail_at_end: bool,
    ended: Arc<AtomicBool>,
}

impl CatalogSource for StreamingSource {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        panic!("catalogue cache must use the streaming source");
    }

    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        Ok(Box::new(self.clone()))
    }
}

impl Read for StreamingSource {
    fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
        if self.bytes.is_empty() {
            self.ended.store(true, Ordering::Relaxed);
            if self.fail_at_end {
                return Err(io::Error::other("connection reset after the catalogue"));
            }
        }
        let limit = dest.len().min(7);
        self.bytes.read(&mut dest[..limit])
    }
}

#[test]
fn streaming_download_preserves_exact_canonical_generation_and_validates_before_clock() {
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path());
    let source = StreamingSource {
        bytes: br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame",
            "unused":{"z":1.5e-2,"a":"\u00e9","z":-0.0},
            "unknown": [null,true,{"$serde_json::private::RawValue":"literal upstream key"}]}]"#,
        fail_at_end: false,
        ended: Arc::new(AtomicBool::new(false)),
    };
    let loaded = cache
        .load_with_clock(&source, &|| {
            assert!(source.ended.load(Ordering::Relaxed));
            100
        })
        .unwrap();
    assert_eq!(loaded.source(), CatalogLoadSource::Network);
    let canonical = serde_json::from_slice::<Value>(source.bytes)
        .unwrap()
        .to_string();
    let mut digest = Sha256::new();
    digest.update(100_u64.to_le_bytes());
    digest.update(canonical.as_bytes());
    let hash = digest.finalize();
    let expected = format!(
        "{{\"fetched_unix\":100,\"catalog\":{canonical},\"content_hash\":\"{}\"}}",
        hex(&hash)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("catalog-generation.json")).unwrap(),
        expected
    );
}

#[test]
fn rejected_streams_leave_previous_generation_intact() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path());
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let generation = dir.path().join("catalog-generation.json");
    let projection = dir.path().join("catalog-projection.bin");
    let original_generation = fs::read(&generation).unwrap();
    let original_projection = fs::read(&projection).unwrap();
    let bad_streams: [(&[u8], bool); 3] = [
        (
            br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"First","name":"Second"}]"#,
            false,
        ),
        (
            br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame"}] {}"#,
            false,
        ),
        (VALID, true),
    ];
    for (bytes, fail_at_end) in bad_streams {
        let source = StreamingSource {
            bytes,
            fail_at_end,
            ended: Arc::new(AtomicBool::new(false)),
        };
        let loaded = cache
            .load_with_clock(&source, &|| {
                panic!("invalid downloads must not read the clock")
            })
            .unwrap();
        assert_eq!(loaded.source(), CatalogLoadSource::StaleCache);
        assert_eq!(loaded.fetched_unix(), 100);
        assert_eq!(fs::read(&generation).unwrap(), original_generation);
        assert_eq!(fs::read(&projection).unwrap(), original_projection);
    }
}

#[test]
fn interrupted_temporary_generation_is_never_loaded() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    fs::create_dir_all(dir.path().join("catalog")).unwrap();
    fs::write(
        dir.path().join("catalog/catalog-generation.tmp-99"),
        b"partial",
    )
    .unwrap();
    assert!(
        cache
            .load(
                &Source {
                    result: Err(CatalogFetch::Unavailable),
                    calls: Cell::new(0)
                },
                100
            )
            .is_err()
    );
}

#[test]
fn mismatched_content_hash_rejects_the_entire_generation() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let path = dir.path().join("catalog/catalog-generation.json");
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    envelope["fetched_unix"] = 999.into();
    fs::write(path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    assert!(
        cache
            .load(
                &Source {
                    result: Err(CatalogFetch::Unavailable),
                    calls: Cell::new(0)
                },
                200
            )
            .is_err()
    );
}

#[test]
fn reformatted_generation_keeps_canonical_integrity() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog-generation.json");
    let cache = CatalogCache::new(dir.path());
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let mut generation: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Whitespace and envelope key ordering do not affect the canonical content hash.
    fs::write(&path, serde_json::to_vec_pretty(&generation).unwrap()).unwrap();
    let loaded = cache.load_cached().unwrap();
    assert_eq!(loaded.fetched_unix(), 100);
    assert_eq!(
        loaded
            .index()
            .resolve("/Lotus/Powersuits/Test/Test")
            .unwrap()
            .name(),
        "Test Frame"
    );

    // A changed catalogue with the old digest remains rejected.
    generation["catalog"][0]["name"] = "Tampered Frame".into();
    fs::write(&path, serde_json::to_vec_pretty(&generation).unwrap()).unwrap();
    assert!(cache.load_cached().is_err());
}

#[test]
fn legacy_sequence_envelope_rebuilds_projection() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog-generation.json");
    let cache = CatalogCache::new(dir.path());
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let generation: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let sequence = serde_json::json!([
        generation["fetched_unix"],
        generation["catalog"],
        generation["content_hash"]
    ]);
    fs::write(&path, serde_json::to_vec(&sequence).unwrap()).unwrap();
    assert_eq!(cache.load_cached().unwrap().fetched_unix(), 100);
}

#[test]
fn duplicate_catalogue_keys_keep_the_original_value_semantics() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog-generation.json");
    let cache = CatalogCache::new(dir.path());
    cache
        .load(
            &Source {
                result: Ok(VALID.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let content = fs::read_to_string(&path).unwrap();
    let changed = content.replace(
        "\"name\":\"Test Frame\"",
        "\"name\":\"Ignored\",\"name\":\"Test Frame\"",
    );
    assert_ne!(content, changed);
    fs::write(path, changed).unwrap();
    let loaded = cache.load_cached().unwrap();
    assert_eq!(
        loaded
            .index()
            .resolve("/Lotus/Powersuits/Test/Test")
            .unwrap()
            .name(),
        "Test Frame"
    );
}

#[test]
fn concurrent_writers_leave_one_whole_valid_generation() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog");
    std::thread::scope(|scope| {
        for now in [100, 200] {
            let path = path.clone();
            scope.spawn(move || {
                let outcome = CatalogCache::new(path).load(
                    &Source {
                        result: Ok(VALID.to_vec()),
                        calls: Cell::new(0),
                    },
                    now,
                );
                // Either writer may lose the race to replace the generation file. On Windows
                // the replace of a destination being replaced at the same moment fails
                // transiently (MoveFileExW), and the loser reporting CacheWrite is a
                // legitimate outcome, since the invariant under test is that one whole valid
                // generation survives, asserted below. Any other failure is a bug.
                if let Err(error) = outcome
                    && !matches!(error, CatalogCacheError::CacheWrite)
                {
                    panic!("unexpected cache error under concurrent writers: {error}");
                }
            });
        }
    });
    let loaded = CatalogCache::new(path)
        .load(
            &Source {
                result: Err(CatalogFetch::Unavailable),
                calls: Cell::new(0),
            },
            300,
        )
        .unwrap();
    assert!(matches!(loaded.fetched_unix(), 100 | 200));
    assert!(
        loaded
            .index()
            .resolve("/Lotus/Powersuits/Test/Test")
            .is_some()
    );
}

#[test]
fn fails_honestly_without_network_or_a_valid_cache() {
    let dir = tempdir().unwrap();
    let cache = CatalogCache::new(dir.path().join("catalog"));
    assert!(
        cache
            .load(
                &Source {
                    result: Err(CatalogFetch::Unavailable),
                    calls: Cell::new(0)
                },
                100
            )
            .is_err()
    );
}

impl RelicCatalogSource for StreamingSource {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        panic!("expected stream")
    }
    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        Ok(Box::new(self.clone()))
    }
    fn snapshot_date(&self) -> Option<&'static str> {
        Some("2026-07-24")
    }
}

#[test]
fn relic_stream_preserves_canonical_hash_and_rejects_bad_refreshes() {
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let cache = RelicCatalogCache::new(dir.path());
    let bytes = br#"[{"uniqueName":"/Lotus/Types/Game/Projections/Test","name":"first","unused":{"z":1,"a":2,"z":3},"rewards":[{"item":{"name":" Forma "}}]}]"#;
    let source = StreamingSource {
        bytes,
        fail_at_end: false,
        ended: Arc::new(AtomicBool::new(false)),
    };
    let loaded = cache
        .load_with_clock(&source, &|| {
            assert!(source.ended.load(Ordering::Relaxed));
            100
        })
        .unwrap();
    assert_eq!(loaded.snapshot_date(), Some("2026-07-24"));
    let canonical = serde_json::from_slice::<serde_json::Value>(bytes)
        .unwrap()
        .to_string();
    let mut digest = Sha256::new();
    digest.update(100_u64.to_le_bytes());
    digest.update(canonical.as_bytes());
    let mut dated = Sha256::new();
    dated.update(hex(&digest.finalize()));
    dated.update(b"2026-07-24");
    let expected = format!(
        "{{\"fetched_unix\":100,\"catalog\":{canonical},\"content_hash\":\"{}\",\"snapshot_date\":\"2026-07-24\"}}",
        hex(&dated.finalize())
    );
    let path = dir.path().join("relic-generation.json");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    for (bytes, fail_at_end) in [
        (VALID_RELICS, true),
        (
            br#"[{"uniqueName":"a","uniqueName":"b"}]"#.as_slice(),
            false,
        ),
        (b"[] {}".as_slice(), false),
        (b"[]".as_slice(), false),
        (
            br#"[{"uniqueName":"/Lotus/Types/Game/Projections/Test","rewards":[{"item":{"name":" "}}]}]"#.as_slice(),
            false,
        ),
        (
            br#"[{"uniqueName":"/Lotus/NotARelic","rewards":[{"item":{"name":"Forma"}}]}]"#.as_slice(),
            false,
        ),
    ] {
        let source = StreamingSource {
            bytes,
            fail_at_end,
            ended: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(
            cache
                .load_with_clock(&source, &|| panic!("invalid stream read clock"))
                .unwrap()
                .source(),
            CatalogLoadSource::StaleCache
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }
    let cold = RelicCatalogCache::new(dir.path()).load_cached().unwrap();
    assert_eq!(cold.fetched_unix(), 100);
    assert_eq!(cold.index().reward_names().collect::<Vec<_>>(), ["Forma"]);
    let mut envelope: serde_json::Value = serde_json::from_str(&expected).unwrap();
    fs::write(&path, serde_json::to_vec_pretty(&envelope).unwrap()).unwrap();
    assert_eq!(
        cache.load_cached().unwrap().index().tables()[0].rewards[0].name,
        "Forma"
    );
    envelope["snapshot_date"] = "2026-07-25".into();
    fs::write(path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    assert!(cache.load_cached().is_err());
}

#[test]
fn relic_cached_generation_accepts_legacy_order_and_duplicate_row_fields() {
    let dir = tempdir().unwrap();
    let cache = RelicCatalogCache::new(dir.path());
    cache
        .load(
            &Source {
                result: Ok(VALID_RELICS.to_vec()),
                calls: Cell::new(0),
            },
            100,
        )
        .unwrap();
    let path = dir.path().join("relic-generation.json");
    let content = fs::read_to_string(&path).unwrap().replace(
        "\"name\":\"Forma Blueprint\"",
        "\"name\":\"ignored\",\"name\":\"Forma Blueprint\"",
    );
    fs::write(&path, content).unwrap();
    assert_eq!(
        cache.load_cached().unwrap().index().tables()[0].rewards[0].name,
        "Forma Blueprint"
    );
    let generation: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let sequence = serde_json::json!([
        generation["fetched_unix"],
        generation["catalog"],
        generation["content_hash"]
    ]);
    fs::write(path, serde_json::to_vec(&sequence).unwrap()).unwrap();
    assert_eq!(cache.load_cached().unwrap().fetched_unix(), 100);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
