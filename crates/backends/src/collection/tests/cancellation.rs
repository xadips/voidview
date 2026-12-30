use super::*;

#[test]
fn cancelled_scan_stops_before_the_next_chunk_and_request() {
    struct InterruptedGame {
        cancel: CancelToken,
        reads: Arc<AtomicUsize>,
    }
    impl ProcessDiscovery for InterruptedGame {
        fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
            Ok(Some(GameProcess::new(7)))
        }
    }
    impl MemoryReader for InterruptedGame {
        fn readable_regions(
            &self,
            _: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![ReadableRegion::classified(
                0x1000,
                3 * 1024 * 1024,
                RegionScanPriority::WritableAnonymous,
            )])
        }
        fn read_at(
            &self,
            _: &GameProcess,
            _: u64,
            output: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.cancel.cancel();
            output.fill(0);
            Ok(output.len())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let spy = Arc::<Spy>::default();
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let game_reads = Arc::clone(&reads);
    let transport_spy = Arc::clone(&spy);
    let backend = working(dir.path(), &spy).with_game(
        Box::new(move || {
            Box::new(InterruptedGame {
                cancel: token.clone(),
                reads: Arc::clone(&game_reads),
            })
        }),
        Box::new(move || {
            Ok(Box::new(Transport(
                Arc::clone(&transport_spy),
                Ok(INVENTORY.to_vec()),
            )))
        }),
    );
    assert_eq!(
        backend.acquire_inventory(&cancel).unwrap_err(),
        BackendError::Cancelled
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(spy.fetches.load(Ordering::SeqCst), 0);
    assert!(backend.load_saved().unwrap().rows.is_empty());
}

#[test]
fn cancelled_read_waiting_for_profile_lock_does_not_delay_the_next_read() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let spy = Arc::<Spy>::default();
    let mut backend = working(dir.path(), &spy);
    backend.profiles = Some(Arc::new(ManagedProfiles {
        root: dir.path().to_owned(),
        manager: Mutex::new(None),
    }));
    let backend = Arc::new(backend);
    let profiles = Arc::clone(backend.profiles.as_ref().unwrap());
    let guard = profiles.manager.lock().unwrap();
    let cancel = CancelToken::new();
    let worker_cancel = cancel.clone();
    let worker = Arc::clone(&backend);
    let (sender, receiver) = mpsc::channel();
    let thread = thread::spawn(move || {
        sender
            .send(worker.acquire_inventory(&worker_cancel))
            .unwrap();
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while spy.games_built.load(Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "worker did not reach profile lock"
        );
        thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    assert_eq!(
        receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err(),
        BackendError::Cancelled
    );
    assert_eq!(spy.fetches.load(Ordering::SeqCst), 0);
    drop(guard);
    thread.join().unwrap();
    let next = backend.acquire_inventory(&CancelToken::new()).unwrap();
    assert_eq!(next.rows.len(), 1);
    assert_eq!(spy.fetches.load(Ordering::SeqCst), 1);
}
