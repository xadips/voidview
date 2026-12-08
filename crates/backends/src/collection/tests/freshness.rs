use super::*;

#[test]
fn catalogue_attempt_order_follows_the_source_lock_and_survives_restart() {
    use runtime::collection::{CatalogObservation, DatasetAttempt, ItemKind};
    struct Gate {
        inner: Arc<LiveInventory>,
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl InventoryBackend for Gate {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.inner.load_saved()
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.inner.acquire_inventory(cancel)
        }
        fn acquire_inventory_tracked(
            &self,
            cancel: &CancelToken,
            report: &dyn Fn(CatalogObservation),
        ) -> Result<InventoryRead, BackendError> {
            self.inner.acquire_inventory_tracked(cancel, report)
        }
        fn item_data(&self) -> Option<&dyn ItemData> {
            Some(self)
        }
    }
    impl ItemData for Gate {
        fn now_unix(&self) -> u64 {
            self.inner.items.now_unix()
        }
        fn cached_attempt(&self, kind: ItemKind) -> Option<DatasetAttempt> {
            self.inner.items.cached_attempt(kind)
        }
        fn save_attempt(&self, kind: ItemKind, attempt: DatasetAttempt) {
            self.inner.items.save_attempt(kind, attempt)
        }
        fn cached_catalog(&self) -> Option<CatalogRead> {
            self.inner.items.cached_catalog()
        }
        fn cached_relic_catalog(&self) -> Option<RelicCatalogRead> {
            self.inner.items.cached_relic_catalog()
        }
        fn cached_prices(&self) -> Option<PriceTable> {
            self.inner.items.cached_prices()
        }
        fn fetch_catalog(
            &self,
            now: u64,
            cancel: &CancelToken,
        ) -> Result<CatalogRead, BackendError> {
            self.inner.items.fetch_catalog(now, cancel)
        }
        fn fetch_catalog_tracked(
            &self,
            now: u64,
            cancel: &CancelToken,
            report: &dyn Fn(CatalogObservation),
        ) -> Result<CatalogRead, BackendError> {
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(60))
                .unwrap();
            self.inner.items.fetch_catalog_tracked(now, cancel, report)
        }
        fn fetch_relic_catalog(
            &self,
            now: u64,
            cancel: &CancelToken,
        ) -> Result<RelicCatalogRead, BackendError> {
            self.inner.items.fetch_relic_catalog(now, cancel)
        }
        fn fetch_price_dump(
            &self,
            now: u64,
            cancel: &CancelToken,
        ) -> Result<PriceTable, BackendError> {
            self.inner.items.fetch_price_dump(now, cancel)
        }
        fn save_prices(&self, table: &PriceTable) -> Result<(), BackendError> {
            self.inner.items.save_prices(table)
        }
        fn lookup_price(&self, name: &str, cancel: &CancelToken) -> PriceLookup {
            self.inner.items.lookup_price(name, cancel)
        }
    }
    for last_fails in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let stamp = now() + 3600;
        let catalog_dir = dir.path().join("catalog");
        CatalogCache::new(&catalog_dir)
            .load(
                &Scripted {
                    catalog: Mutex::new(vec![Ok(TEST_CATALOG.to_vec())]),
                    requests: Arc::default(),
                },
                stamp - runtime::collection::CATALOG_MAX_AGE - 1,
            )
            .unwrap();
        let answers = if last_fails {
            vec![Err(CatalogFetch::Unavailable), Ok(TEST_CATALOG.to_vec())]
        } else {
            vec![Ok(TEST_CATALOG.to_vec()), Err(CatalogFetch::Unavailable)]
        };
        let items = LiveItemData::new(&catalog_dir, dir.path().join("prices"))
            .with_sources(
                Scripted {
                    catalog: Mutex::new(answers),
                    requests: Arc::default(),
                },
                Relics(Ok(RELICS.to_vec())),
                Dumps(Vec::new()),
                Unavailable,
            )
            .with_clock(move || stamp);
        let inner = Arc::new(
            LiveInventory::with_store(SqliteStore::in_memory().unwrap(), items)
                .unwrap()
                .with_game(
                    Box::new(|| Box::new(running_game())),
                    Box::new(|| Ok(Box::new(UnavailableInventory))),
                ),
        );
        let (entered, waiting) = mpsc::sync_channel(0);
        let (release, blocked) = mpsc::channel();
        let fake = Arc::new(runtime::fake::FakeBackend::new().with_setup(
            runtime::access::PersistedSetup {
                mode: runtime::access::AccessMode::Full,
                preferences: runtime::access::Preferences::default(),
            },
        ));
        let mut backends = fake.backends();
        backends.inventory = Arc::new(Gate {
            inner: Arc::clone(&inner),
            entered,
            release: Mutex::new(blocked),
        });
        let runtime = runtime::Runtime::start(backends).unwrap();
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !runtime
            .snapshot()
            .slices
            .collection
            .catalog_freshness
            .available
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let item_id = runtime.dispatch(runtime::collection::CollectionIntent::RefreshItemData);
        waiting.recv_timeout(Duration::from_secs(60)).unwrap();
        let inventory_id =
            runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        assert!(matches!(
            finish(&runtime, &subscription, &wakes, inventory_id),
            runtime::Outcome::Failed(_)
        ));
        release.send(()).unwrap();
        let _ = finish(&runtime, &subscription, &wakes, item_id);
        let status = runtime
            .snapshot()
            .slices
            .collection
            .catalog_freshness
            .clone();
        assert_eq!(status.attempt_unix, Some(stamp));
        assert_eq!(status.success_unix, Some(stamp));
        assert_eq!(status.failed, last_fails);
        assert!(status.available);
        runtime.shutdown();
        let cached = LiveItemData::offline(&catalog_dir, dir.path().join("prices"));
        assert_eq!(
            cached.cached_attempt(ItemKind::Catalog).unwrap(),
            DatasetAttempt {
                at_unix: stamp,
                failed: last_fails
            }
        );
        assert_eq!(cached.cached_catalog().unwrap().fetched_unix, stamp);
    }
}

#[test]
fn price_walkback_does_not_replace_newer_held_coverage() {
    use runtime::collection::ItemKind;
    struct FailToday {
        today: String,
        yesterday: String,
    }
    impl CollectionPriceSource for FailToday {
        fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch> {
            if date == self.today {
                Err(PriceFetch::Unavailable)
            } else if date == self.yesterday {
                Ok(br#"{"Serration": [{"order_type":"sell","median":50.0,"volume":12}]}"#.to_vec())
            } else {
                Err(PriceFetch::Missing)
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let stamp = 1_785_000_000;
    let today = warframe_acquisition::civil_date(stamp);
    let yesterday = warframe_acquisition::civil_date(stamp - 86_400);
    let items = LiveItemData::new(dir.path().join("catalog"), dir.path().join("prices"))
        .with_sources(
            Unavailable,
            Unavailable,
            FailToday {
                today: today.clone(),
                yesterday,
            },
            Unavailable,
        )
        .with_clock(move || stamp);
    let mut held = PriceTable::from_dump_json(
        br#"{"Serration": [{"order_type":"sell","median":90.0,"volume":12}]}"#,
        &today,
    )
    .unwrap();
    held.set_fetched_unix(stamp - 100);
    items.save_prices(&held).unwrap();
    let inventory = LiveInventory::with_store(SqliteStore::in_memory().unwrap(), items).unwrap();
    let mut backends = Arc::new(runtime::fake::FakeBackend::new()).backends();
    backends.inventory = Arc::new(inventory);
    let runtime = runtime::Runtime::start(backends).unwrap();
    let (wake, wakes) = mpsc::channel();
    let subscription = runtime.subscribe(move || {
        let _ = wake.send(());
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !runtime
        .snapshot()
        .slices
        .collection
        .prices_freshness
        .available
    {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let id = runtime.dispatch(runtime::collection::CollectionIntent::RefreshItemData);
    assert!(matches!(
        finish(&runtime, &subscription, &wakes, id),
        runtime::Outcome::Failed(_)
    ));
    let status = runtime
        .snapshot()
        .slices
        .collection
        .prices_freshness
        .clone();
    assert!(status.available && status.failed);
    assert_eq!(status.attempt_unix, Some(stamp));
    assert_eq!(status.success_unix, Some(stamp - 100));
    runtime.shutdown();
    let offline = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
    let cached = offline.cached_prices().unwrap();
    assert_eq!(cached.dump_date(), today);
    assert_eq!(cached.fetched_unix(), Some(stamp - 100));
    assert!(offline.cached_attempt(ItemKind::Prices).unwrap().failed);
}
