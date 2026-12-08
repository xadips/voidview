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
