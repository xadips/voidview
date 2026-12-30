use super::*;

#[test]
fn verified_accounts_bind_separate_stores_and_restore_offline() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let selector = Arc::new(Mutex::new("00112233445566778899aabb".to_owned()));
    let chosen = Arc::clone(&selector);
    let spy = Arc::<Spy>::default();
    let transport_spy = Arc::clone(&spy);
    let items = LiveItemData::new(root.path().join("catalog"), root.path().join("prices"))
        .with_sources(
            Scripted {
                catalog: Mutex::new(vec![Ok(TEST_CATALOG.to_vec())]),
                requests: Arc::default(),
            },
            Relics(Ok(RELICS.to_vec())),
            Dumps(Vec::new()),
            Market(PriceLookup::Unavailable),
        );
    let lease = crate::storage_lease::exclusive(root.path()).unwrap();
    let backend = LiveInventory::managed(root.path(), items, vec![lease])
        .unwrap()
        .with_game(
            Box::new(move || {
                let id = chosen.lock().unwrap().clone();
                let candidate =
                    format!("noise?accountId={id}&nonce=123456789012345678&platform=synthetic ");
                Box::new(Game {
                    process: Some(GameProcess::new(7)),
                    memory: candidate.repeat(3).into_bytes(),
                })
            }),
            Box::new(move || {
                Ok(Box::new(Transport(
                    Arc::clone(&transport_spy),
                    Ok(INVENTORY.to_vec()),
                )))
            }),
        );
    assert!(backend.load_saved().unwrap().rows.is_empty());
    assert!(!root.path().join("voidview.sqlite3").exists());
    assert!(!root.path().join("account-seed-v1").exists());
    let mut read_a = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
        .unwrap();
    let a = read_a.profile.take().unwrap().0;
    assert_eq!(a.profile_id(), Some(1));
    assert!(a.load_saved().unwrap().rows.is_empty());
    a.save_accepted_inventory(
        read_a.pending_snapshot.unwrap(),
        SnapshotMeta::new(
            SnapshotInstant::from_unix_seconds(1_700_000_002).unwrap(),
            "fixture".into(),
            "test".into(),
        )
        .unwrap(),
        read_a.facts,
        1,
    )
    .unwrap();
    *selector.lock().unwrap() = "ffeeddccbbaa998877665544".into();
    let mut read_b = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
        .unwrap();
    let b = read_b.profile.take().unwrap().0;
    assert_eq!(b.profile_id(), Some(2));
    assert!(b.load_saved().unwrap().rows.is_empty());
    assert!(!a.load_saved().unwrap().rows.is_empty());
    let stale_trade = runtime::data::Trade {
        id: "trade:1000:1".into(),
        at: 1001,
        kind: runtime::data::TradeKind::Sale,
        item: "Fixture".into(),
        quantity: 1,
        platinum: 10,
        partner: None,
        source: "EE.log".into(),
        category: "Mod".into(),
    };
    assert!(a.record_data_trade(stale_trade).unwrap());
    assert_eq!(a.load_data().unwrap().trades.len(), 1);
    assert!(b.load_data().unwrap().trades.is_empty());
    b.save_accepted_inventory(
        read_b.pending_snapshot.unwrap(),
        SnapshotMeta::new(
            SnapshotInstant::from_unix_seconds(1_700_000_001).unwrap(),
            "fixture".into(),
            "test".into(),
        )
        .unwrap(),
        read_b.facts,
        1,
    )
    .unwrap();
    *selector.lock().unwrap() = "00112233445566778899aabb".into();
    let again = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
        .unwrap();
    assert_eq!(again.profile.unwrap().0.profile_id(), Some(1));
    assert_eq!(backend.profile_ids().unwrap(), vec![1, 2]);
    assert!(
        !backend
            .open_saved_profile(1)
            .unwrap()
            .0
            .load_saved()
            .unwrap()
            .rows
            .is_empty()
    );
    assert!(crate::storage_lease::exclusive(root.path()).is_err());
    drop(backend);
    assert!(crate::storage_lease::exclusive(root.path()).is_err());
    drop((a, b));
    let lease = crate::storage_lease::exclusive(root.path()).unwrap();
    let offline_items =
        LiveItemData::offline(root.path().join("catalog"), root.path().join("prices"));
    let reopened = LiveInventory::managed(root.path(), offline_items, vec![lease]).unwrap();
    assert_eq!(reopened.profile_ids().unwrap(), vec![1, 2]);
    assert_eq!(
        reopened.latest_saved_profile(&CancelToken::new()).unwrap(),
        Some(1)
    );
    let restored_a = reopened.open_saved_profile(1).unwrap().0;
    let restored_b = reopened.open_saved_profile(2).unwrap().0;
    assert!(!restored_a.load_saved().unwrap().rows.is_empty());
    assert_eq!(restored_a.load_data().unwrap().trades.len(), 1);
    assert!(restored_b.load_data().unwrap().trades.is_empty());
    assert!(
        reopened
            .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
            .is_err()
    );
}

#[cfg(windows)]
#[test]
fn managed_backend_accepts_a_canonical_local_directory() {
    let root = tempfile::tempdir_in(std::env::var_os("LOCALAPPDATA").unwrap()).unwrap();
    let path = std::fs::canonicalize(root.path()).unwrap();
    let lease = crate::storage_lease::exclusive(&path).unwrap();
    let items = LiveItemData::offline(path.join("catalog"), path.join("prices"));
    let backend = LiveInventory::managed(&path, items, vec![lease]).unwrap();
    assert!(backend.profile_ids().unwrap().is_empty());
    assert!(backend.open_saved_profile(0).is_err());
    drop(backend);
    let _lease = crate::storage_lease::exclusive(&path).unwrap();
    crate::account_profiles::clear_under_lease(&path, None).unwrap();
}

#[cfg(unix)]
#[test]
fn profile_list_does_not_follow_legacy_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(
        "/nonexistent/remote-legacy",
        root.path().join("voidview.sqlite3"),
    )
    .unwrap();
    let lease = crate::storage_lease::exclusive(root.path()).unwrap();
    let backend = LiveInventory::managed(
        root.path(),
        LiveItemData::offline(root.path().join("c"), root.path().join("p")),
        vec![lease],
    )
    .unwrap();
    assert!(backend.profile_ids().unwrap().is_empty());
}

#[test]
fn market_pair_key_is_stable_and_requires_a_live_managed_profile() {
    let dir = tempfile::tempdir().unwrap();
    let make = || {
        let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
        LiveInventory::managed(dir.path(), items, Vec::new()).unwrap()
    };
    let mut inventory = make();
    assert_eq!(inventory.market_pair_key("id:market-a"), None);
    inventory.profile_id = Some(1);
    let version = dir.path().join("accounts/v1");
    inventory.account_database = Some(version.join("a".repeat(64)).join("voidview.sqlite3"));
    let first = inventory.market_pair_key("id:market-a").unwrap();
    let mut reopened = make();
    reopened.profile_id = Some(1);
    reopened.account_database = inventory.account_database.clone();
    assert_eq!(reopened.market_pair_key("id:market-a"), Some(first));
    assert_ne!(reopened.market_pair_key("id:market-b"), Some(first));
    reopened.account_database = Some(version.join("b".repeat(64)).join("voidview.sqlite3"));
    assert_ne!(reopened.market_pair_key("id:market-a"), Some(first));
    reopened.saved_copy = Some(ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"saved"));
    assert_eq!(reopened.market_pair_key("id:market-a"), None);
    reopened.saved_copy = None;
    reopened.account_database = Some(dir.path().join("voidview.sqlite3"));
    assert_eq!(reopened.market_pair_key("id:market-a"), None);
}

#[test]
fn latest_saved_profile_restores_legacy_without_modifying_database() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = root.path().join("voidview.sqlite3");
    let mut store = SqliteStore::open(&path).unwrap();
    let (snapshot, _) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(INVENTORY)
        .unwrap();
    store
        .replace_collection(&snapshot, &SnapshotMeta::fake("fixture").unwrap())
        .unwrap();
    drop(store);
    let before = std::fs::read(&path).unwrap();
    let lease = crate::storage_lease::exclusive(root.path()).unwrap();
    let backend = LiveInventory::managed(
        root.path(),
        LiveItemData::offline(root.path().join("c"), root.path().join("p")),
        vec![lease],
    )
    .unwrap();
    assert_eq!(
        backend.latest_saved_profile(&CancelToken::new()).unwrap(),
        Some(0)
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!root.path().join("account-seed-v1").exists());
}

#[test]
fn a_bound_profile_refreshes_from_the_login_its_parent_found() {
    const LEN: usize = 4 * 1024 * 1024;
    struct Counted(Game, Arc<AtomicUsize>);
    impl ProcessDiscovery for Counted {
        fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
            self.0.discover()
        }
    }
    impl MemoryReader for Counted {
        fn readable_regions(
            &self,
            process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            self.0.readable_regions(process)
        }
        fn read_at(
            &self,
            process: &GameProcess,
            address: u64,
            output: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let read = self.0.read_at(process, address, output)?;
            self.1.fetch_add(read, Ordering::SeqCst);
            Ok(read)
        }
    }

    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let items = LiveItemData::new(root.path().join("catalog"), root.path().join("prices"))
        .with_sources(
            Scripted {
                catalog: Mutex::new(vec![Ok(TEST_CATALOG.to_vec())]),
                requests: Arc::default(),
            },
            Relics(Ok(RELICS.to_vec())),
            Dumps(Vec::new()),
            Market(PriceLookup::Unavailable),
        );
    let read = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&read);
    let spy = Arc::<Spy>::default();
    let lease = crate::storage_lease::exclusive(root.path()).unwrap();
    let backend = LiveInventory::managed(root.path(), items, vec![lease])
        .unwrap()
        .with_game(
            Box::new(move || {
                let login =
                    br#"{"Nonce":123456789012345678,"HUB":{},"id":"00112233445566778899aabb"}"#;
                let mut memory = vec![0; LEN];
                memory[LEN / 2..LEN / 2 + login.len()].copy_from_slice(login);
                let game = Game {
                    process: Some(GameProcess::new(7)),
                    memory,
                };
                Box::new(Counted(game, Arc::clone(&counter)))
            }),
            Box::new(move || {
                Ok(Box::new(Transport(
                    Arc::clone(&spy),
                    Ok(INVENTORY.to_vec()),
                )))
            }),
        );

    let first = backend
        .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
        .unwrap();
    assert!(read.swap(0, Ordering::SeqCst) >= LEN);
    first
        .profile
        .unwrap()
        .0
        .acquire_inventory_tracked(&CancelToken::new(), &|_| {})
        .unwrap();
    assert!(read.load(Ordering::SeqCst) < 8192);
}
