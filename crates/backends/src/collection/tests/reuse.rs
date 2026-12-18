use super::*;

#[test]
fn inventory_reuses_live_index_without_republishing_catalogue_status() {
    let dir = tempfile::tempdir().unwrap();
    let backend = working(dir.path(), &Arc::default());
    let observations = Mutex::new(Vec::new());
    let first = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|event| {
            observations.lock().unwrap().push(event)
        })
        .unwrap();
    assert!(first.catalog.is_some());
    assert_eq!(observations.lock().unwrap().len(), 2);
    let second = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|event| {
            observations.lock().unwrap().push(event)
        })
        .unwrap();
    assert!(second.catalog_reused);
    assert!(Arc::ptr_eq(
        first.catalog.as_ref().unwrap().index.as_ref().unwrap(),
        second.catalog.as_ref().unwrap().index.as_ref().unwrap()
    ));
    assert_eq!(observations.lock().unwrap().len(), 2);
}

#[test]
fn cache_warm_cannot_replace_refresh_and_waiting_inventory_can_cancel() {
    struct Blocked {
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl CatalogSource for Blocked {
        fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            Ok(CATALOG.to_vec())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    CatalogCache::new(dir.path())
        .load(
            &Scripted {
                catalog: Mutex::new(vec![Ok(CATALOG.to_vec())]),
                requests: Arc::default(),
            },
            1,
        )
        .unwrap();
    let (entered, waiting) = mpsc::sync_channel(0);
    let (release, blocked) = mpsc::channel();
    let data = Arc::new(
        LiveItemData::new(dir.path(), dir.path())
            .with_sources(
                Blocked {
                    entered,
                    release: Mutex::new(blocked),
                },
                Relics(Ok(RELICS.to_vec())),
                Dumps(Vec::new()),
                Market(PriceLookup::Unavailable),
            )
            .with_clock(|| 100),
    );
    std::thread::scope(|scope| {
        let fetch = scope.spawn(|| data.fetch_catalog(100, &CancelToken::new()).unwrap());
        waiting.recv_timeout(Duration::from_secs(30)).unwrap();
        let cancel = CancelToken::new();
        let waiter_data = Arc::clone(&data);
        let waiter_cancel = cancel.clone();
        let waiting_inventory =
            scope.spawn(move || waiter_data.fetch_catalog_inner(100, &waiter_cancel, None, true));
        cancel.cancel();
        assert!(matches!(
            waiting_inventory.join().unwrap(),
            Err(BackendError::Cancelled)
        ));
        let warm = scope.spawn(|| data.cached_catalog().unwrap());
        release.send(()).unwrap();
        let fetched = fetch.join().unwrap();
        let cached = warm.join().unwrap();
        assert_eq!(cached.fetched_unix, 100);
        assert!(Arc::ptr_eq(
            fetched.index.as_ref().unwrap(),
            cached.index.as_ref().unwrap()
        ));
    });
}

#[test]
fn failed_refresh_keeps_the_held_index_available_for_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::default();
    let data = live(
        dir.path(),
        vec![Err(CatalogFetch::Unavailable), Ok(CATALOG.to_vec())],
        &calls,
    )
    .with_clock(|| 100);
    let cancel = CancelToken::new();
    let held = data.fetch_catalog(100, &cancel).unwrap();
    let cached = data.cached_catalog().unwrap();
    assert_eq!(cached.source, CatalogLoadSource::StaleCache);
    assert!(Arc::ptr_eq(
        held.index.as_ref().unwrap(),
        cached.index.as_ref().unwrap()
    ));
    let failed = data.fetch_catalog(100, &cancel).unwrap();
    assert_eq!(failed.source, CatalogLoadSource::StaleCache);
    drop(failed);
    let (reused, yes) = data.fetch_catalog_inner(100, &cancel, None, true).unwrap();
    assert!(yes);
    assert!(Arc::ptr_eq(
        held.index.as_ref().unwrap(),
        reused.index.as_ref().unwrap()
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn reuse_requires_live_fresh_index_and_explicit_refresh_fetches() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(100));
    let data = LiveItemData::new(dir.path(), dir.path())
        .with_sources(
            Scripted {
                catalog: Mutex::new(vec![Ok(CATALOG.to_vec()); 4]),
                requests: Arc::clone(&calls),
            },
            Relics(Ok(RELICS.to_vec())),
            Dumps(Vec::new()),
            Market(PriceLookup::Unavailable),
        )
        .with_clock({
            let clock = Arc::clone(&clock);
            move || clock.load(Ordering::SeqCst)
        });
    let cancel = CancelToken::new();
    let first = data.fetch_catalog(100, &cancel).unwrap();
    let (same, reused) = data.fetch_catalog_inner(100, &cancel, None, true).unwrap();
    assert!(reused);
    assert!(Arc::ptr_eq(
        first.index.as_ref().unwrap(),
        same.index.as_ref().unwrap()
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let refreshed = data.fetch_catalog(100, &cancel).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!Arc::ptr_eq(
        first.index.as_ref().unwrap(),
        refreshed.index.as_ref().unwrap()
    ));
    clock.store(100 + runtime::collection::CATALOG_MAX_AGE, Ordering::SeqCst);
    let (stale, reused) = data
        .fetch_catalog_inner(clock.load(Ordering::SeqCst), &cancel, None, true)
        .unwrap();
    assert!(!reused);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(stale);
    let (_, reused) = data
        .fetch_catalog_inner(clock.load(Ordering::SeqCst), &cancel, None, true)
        .unwrap();
    assert!(!reused, "expired weak reference must fetch");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[test]
fn older_fallback_does_not_displace_current_held_index() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::default();
    let data = live(
        dir.path(),
        vec![Err(CatalogFetch::Unavailable), Ok(CATALOG.to_vec())],
        &calls,
    )
    .with_clock(|| 100);
    let cancel = CancelToken::new();
    let held = data.fetch_catalog(100, &cancel).unwrap();
    let old_source = Scripted {
        catalog: Mutex::new(vec![Ok(CATALOG.to_vec())]),
        requests: Arc::default(),
    };
    CatalogCache::new(dir.path().join("catalog"))
        .load(&old_source, 10)
        .unwrap();
    let fallback = data.fetch_catalog(100, &cancel).unwrap();
    assert_eq!(fallback.source, CatalogLoadSource::StaleCache);
    assert_eq!(fallback.fetched_unix, 10);
    drop(fallback);
    let (reused, yes) = data.fetch_catalog_inner(100, &cancel, None, true).unwrap();
    assert!(yes);
    assert_eq!(reused.fetched_unix, 100);
    assert!(Arc::ptr_eq(
        held.index.as_ref().unwrap(),
        reused.index.as_ref().unwrap()
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn repeated_public_only_refreshes_publish_and_restore_newer_items() {
    fn compressed(text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        lzma_rs::lzma_compress(&mut std::io::BufReader::new(text.as_bytes()), &mut bytes).unwrap();
        bytes
    }
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let frames = "ExportWarframes_en.json!00_a";
    let next_frames = "ExportWarframes_en.json!00_b";
    let weapons = "ExportWeapons_en.json!00_c";
    let resources = "ExportResources_en.json!00_d";
    let old_index = server
        .mock("GET", "/index")
        .with_status(200)
        .with_body(compressed(&[frames, weapons, resources].join("\n")))
        .create();
    let _frames = server.mock("GET", format!("/m/{frames}").as_str()).with_body(
        r#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/Old","name":"Old","productCategory":"Suits"}]}"#).create();
    let _weapons = server.mock("GET", format!("/m/{weapons}").as_str()).with_body(
        r#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/Old","name":"Weapon","productCategory":"LongGuns"}]}"#).create();
    let _resources = server
        .mock("GET", format!("/m/{resources}").as_str())
        .with_body(r#"{"ExportResources":[{"uniqueName":"/Lotus/Items/A","name":"Material"}]}"#)
        .create();
    let calls = Arc::default();
    let mut data = live(dir.path(), vec![], &calls).with_clock(|| 100);
    data.recipes_enabled = true;
    data.public_catalog = crate::public_catalog::PublicCatalogSource::new(dir.path().to_owned())
        .with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
    let cancel = CancelToken::new();
    let first = data.fetch_catalog(100, &cancel).unwrap();
    assert_eq!(first.source, CatalogLoadSource::StaleCache);
    assert_eq!(first.fetched_unix, 100);
    assert!(
        first
            .index
            .as_ref()
            .unwrap()
            .resolve("/Lotus/Powersuits/Old")
            .is_some()
    );
    drop(old_index);
    let _new_index = server
        .mock("GET", "/index")
        .with_status(200)
        .with_body(compressed(&[next_frames, weapons, resources].join("\n")))
        .create();
    let _new_frames = server.mock("GET", format!("/m/{next_frames}").as_str()).with_body(
        r#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/New","name":"New","productCategory":"Suits"}]}"#).create();
    let second = data.fetch_catalog(100, &cancel).unwrap();
    assert!(second.fetched_unix > first.fetched_unix);
    assert!(
        second
            .index
            .as_ref()
            .unwrap()
            .resolve("/Lotus/Powersuits/New")
            .is_some()
    );
    let restored = LiveItemData::offline(dir.path(), dir.path())
        .cached_catalog()
        .unwrap();
    assert_eq!(restored.fetched_unix, second.fetched_unix);
    assert!(
        restored
            .index
            .unwrap()
            .resolve("/Lotus/Powersuits/New")
            .is_some()
    );
}

#[test]
fn restarted_combined_catalog_uses_the_public_check_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let names = [
        "ExportWarframes_en.json!00_a",
        "ExportWeapons_en.json!00_b",
        "ExportResources_en.json!00_c",
    ];
    let mut compressed = Vec::new();
    lzma_rs::lzma_compress(
        &mut std::io::BufReader::new(
            format!("{}\nExportUpgrades_en.json!00_u\nExportRelicArcane_en.json!00_arc\nExportManifest.json!00_art", names.join("\n")).as_bytes(),
        ),
        &mut compressed,
    )
    .unwrap();
    let _index = server.mock("GET", "/index").with_body(compressed).create();
    let _arcanes = server.mock("GET", "/m/ExportRelicArcane_en.json!00_arc").with_body(r#"{"ExportRelicArcane":[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Future","name":"Future","levelStats":[{}]}]}"#).create();
    let _art = server
        .mock("GET", "/m/ExportManifest.json!00_art")
        .with_body(r#"{"Manifest":[{"uniqueName":"/Lotus/Powersuits/New","textureLocation":"/Lotus/Icons/New.png!00_a"}]}"#)
        .create();
    let _upgrades = server.mock("GET", "/m/ExportUpgrades_en.json!00_u").with_body(r#"{"ExportUpgrades":[{"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Test","name":"Test","type":"PRIMARY"}]}"#).create();
    let _frames = server.mock("GET", format!("/m/{}", names[0]).as_str()).with_body(r#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/New","name":"New","productCategory":"Suits"}]}"#).create();
    let _weapons = server.mock("GET", format!("/m/{}", names[1]).as_str()).with_body(r#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/New","name":"Weapon","productCategory":"LongGuns"}]}"#).create();
    let _resources = server
        .mock("GET", format!("/m/{}", names[2]).as_str())
        .with_body(r#"{"ExportResources":[{"uniqueName":"/Lotus/Items/A","name":"Material"}]}"#)
        .create();
    let calls = Arc::default();
    let mut data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 1_000_000);
    data.recipes_enabled = true;
    data.public_catalog =
        crate::public_catalog::PublicCatalogSource::new(dir.path().join("catalog")).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
    data.fetch_catalog(1_000_000, &CancelToken::new()).unwrap();
    data.public_catalog.refresh(
        &mut warframe_acquisition::CatalogIndex::default(),
        &CancelToken::new(),
        1_025_200,
    );
    drop(data);
    let mut restarted = live(dir.path(), vec![], &calls).with_clock(|| 1_025_200);
    restarted.recipes_enabled = true;
    let cached = restarted.cached_catalog().unwrap();
    assert_eq!(cached.fetched_unix, 1_025_200);
    assert_eq!(
        cached.coverage.as_deref(),
        Some("00_a / 00_b / 00_c / 00_u / 00_arc")
    );
    let cache_path = dir.path().join("catalog/public-equipment.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("artwork_checked");
    std::fs::write(&cache_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let mut legacy_restart = live(dir.path(), vec![], &calls).with_clock(|| 1_025_200);
    legacy_restart.recipes_enabled = true;
    let legacy_read = legacy_restart.cached_catalog().unwrap();
    assert_eq!(legacy_read.fetched_unix, 0);
    assert!(
        legacy_read
            .index
            .unwrap()
            .resolve("/Lotus/Powersuits/New")
            .is_some()
    );
    drop(_index);
    let next_names = ["ExportWarframes_en.json!00_next", names[1], names[2]];
    let mut compressed = Vec::new();
    lzma_rs::lzma_compress(
        &mut std::io::BufReader::new(next_names.join("\n").as_bytes()),
        &mut compressed,
    )
    .unwrap();
    let _next_index = server.mock("GET", "/index").with_body(compressed).create();
    let _next_frames = server.mock("GET", format!("/m/{}", next_names[0]).as_str()).with_body(r#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/Next","name":"Next","productCategory":"Suits"}]}"#).create();
    let mut partial =
        live(dir.path(), vec![Err(CatalogFetch::Unavailable)], &calls).with_clock(|| 1_700_000);
    partial.recipes_enabled = true;
    partial.public_catalog =
        crate::public_catalog::PublicCatalogSource::new(dir.path().join("catalog")).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
    let mut partial_community =
        live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 1_700_000);
    partial_community.recipes_enabled = true;
    partial_community.public_catalog =
        crate::public_catalog::PublicCatalogSource::new(dir.path().join("catalog")).with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
    let partial_read = partial_community
        .fetch_catalog(1_700_000, &CancelToken::new())
        .unwrap();
    assert_eq!(partial_read.source, CatalogLoadSource::StaleCache);
    assert!(
        partial_read
            .index
            .unwrap()
            .resolve("/Lotus/Powersuits/Next")
            .is_some()
    );
    let read = partial
        .fetch_catalog(1_700_000, &CancelToken::new())
        .unwrap();
    assert_eq!(read.source, CatalogLoadSource::StaleCache);
    assert!(read.fetched_unix > cached.fetched_unix);
    assert_eq!(
        read.coverage.as_deref(),
        Some("00_next / 00_b / 00_c / 00_u / 00_arc")
    );
    assert!(
        read.index
            .unwrap()
            .resolve("/Lotus/Powersuits/Next")
            .is_some()
    );
}

#[test]
fn existing_wfcd_cache_without_public_generation_requests_backfill() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::default();
    let data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 1_000_000);
    data.fetch_catalog(1_000_000, &CancelToken::new()).unwrap();

    let mut restarted = live(dir.path(), vec![], &calls).with_clock(|| 1_000_000);
    restarted.recipes_enabled = true;
    let read = restarted.cached_catalog().unwrap();
    assert!(
        read.index
            .unwrap()
            .resolve("/Lotus/Weapons/Tenno/Rifle/Braton")
            .is_some()
    );
    assert!(runtime::collection::catalog_is_stale(
        Some(read.fetched_unix),
        1_000_000
    ));
}

#[test]
fn cancel_during_public_export_finishes_the_catalog_observation() {
    use runtime::collection::CatalogObservation;
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let (entered, waiting) = mpsc::sync_channel(0);
    let (release, blocked) = mpsc::sync_channel(0);
    let blocked = Mutex::new(blocked);
    let _index = server
        .mock("GET", "/index")
        .with_status(200)
        .with_chunked_body(move |_| {
            let _ = entered.send(());
            let _ = blocked.lock().unwrap().recv();
            Ok(())
        })
        .create();
    let calls = Arc::default();
    let mut data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 100);
    data.recipes_enabled = true;
    data.public_catalog = crate::public_catalog::PublicCatalogSource::new(dir.path().to_owned())
        .with_urls(
            format!("{}/index", server.url()),
            format!("{}/m/", server.url()),
        );
    let cancel = CancelToken::new();
    let (events, received) = mpsc::channel();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            data.fetch_catalog_tracked(100, &cancel, &|event| {
                events.send(event).unwrap();
            })
        });
        waiting.recv_timeout(Duration::from_secs(30)).unwrap();
        cancel.cancel();
        assert!(matches!(task.join().unwrap(), Err(BackendError::Cancelled)));
        release.send(()).unwrap();
    });
    let events: Vec<_> = received.try_iter().collect();
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], CatalogObservation::Started { .. }));
    assert!(matches!(events[1], CatalogObservation::Cancelled { .. }));
}

#[test]
fn failed_attempt_reuses_persisted_cache_until_scheduler_refreshes() {
    use runtime::collection::{DatasetAttempt, ItemKind};

    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::default();
    let data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 100);
    let cancel = CancelToken::new();
    drop(data.fetch_catalog(100, &cancel).unwrap());
    let attempt = DatasetAttempt {
        at_unix: 200,
        failed: true,
    };
    data.save_attempt(ItemKind::Catalog, attempt);
    drop(data);

    let restarted = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 100);
    let events = Mutex::new(Vec::new());
    for now in [100, 200 + 24 * 3600] {
        let (read, reused) = restarted
            .fetch_catalog_inner(
                now,
                &cancel,
                Some(&|event| events.lock().unwrap().push(event)),
                true,
            )
            .unwrap();
        assert!(reused);
        assert_eq!(read.source, CatalogLoadSource::StaleCache);
        assert!(read.index.is_some());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(restarted.cached_attempt(ItemKind::Catalog), Some(attempt));
    assert!(events.lock().unwrap().is_empty());
    restarted.fetch_catalog(300, &cancel).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn failed_attempt_without_cache_waits_for_explicit_refresh_even_with_clock_skew() {
    use runtime::collection::{DatasetAttempt, ItemKind};

    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::default();
    let data = live(dir.path(), vec![Ok(CATALOG.to_vec())], &calls).with_clock(|| 100);
    let attempt = DatasetAttempt {
        at_unix: 200,
        failed: true,
    };
    data.save_attempt(ItemKind::Catalog, attempt);
    let cancel = CancelToken::new();
    let events = Mutex::new(Vec::new());
    for now in [100, 200 + 24 * 3600] {
        assert!(matches!(
            data.fetch_catalog_inner(
                now,
                &cancel,
                Some(&|event| events.lock().unwrap().push(event)),
                true
            ),
            Err(BackendError::Catalog(_))
        ));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(data.cached_attempt(ItemKind::Catalog), Some(attempt));
    assert!(events.lock().unwrap().is_empty());
    data.fetch_catalog(200 + 24 * 3600, &cancel).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
