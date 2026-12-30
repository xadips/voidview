//! Account isolation with synthetic aliases and an in-memory acquisition backend.
use crate::{session::Session, setup::setup, wait::wait_until};
use runtime::access::AccessMode;
use runtime::collection::{CollectionIntent, InventoryBackend, InventoryRead, ProfileBinding};
use runtime::data::{DataIntent, ProfileMode};
use runtime::fake::FakeBackend;
use runtime::{BackendError, CancelToken, Intent, Outcome};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

struct Profiles {
    current: Arc<AtomicU32>,
    bound: Option<u32>,
    block: Option<Arc<Block>>,
}
#[derive(Default)]
struct Block {
    entered: std::sync::atomic::AtomicBool,
    release: std::sync::atomic::AtomicBool,
}
impl Drop for Block {
    fn drop(&mut self) {
        self.release.store(true, Ordering::SeqCst);
    }
}
impl InventoryBackend for Profiles {
    fn manages_profiles(&self) -> bool {
        true
    }
    fn profile_id(&self) -> Option<u32> {
        self.bound
    }
    fn profile_ids(&self) -> Result<Vec<u32>, BackendError> {
        Ok(vec![1, 2])
    }
    fn open_saved_profile(&self, id: u32) -> Result<ProfileBinding, BackendError> {
        if id > 2 {
            return Err(BackendError::Refused("unknown profile"));
        }
        Ok(ProfileBinding(Arc::new(Self {
            current: self.current.clone(),
            bound: Some(id),
            block: self.block.clone(),
        })))
    }
    fn record_data_trade(&self, _: runtime::data::Trade) -> Result<bool, BackendError> {
        if let Some(block) = &self.block {
            block.entered.store(true, Ordering::SeqCst);
            while !block.release.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Ok(true)
    }
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        Ok(InventoryRead::default())
    }
    fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
        let id = self.current.load(Ordering::SeqCst);
        if id == 0 {
            return Err(BackendError::Refused("unreadable"));
        }
        Ok(InventoryRead {
            profile: Some(self.open_saved_profile(id)?),
            rows: if self.block.is_some() {
                vec![runtime::collection::CollectionRow {
                    id: "synthetic-preview".into(),
                    name: "Preview".into(),
                    quantity: 1,
                    ..Default::default()
                }]
            } else {
                Vec::new()
            },
            meta: self
                .block
                .as_ref()
                .map(|_| local_store::SnapshotMeta::fake("synced").unwrap()),
            ..InventoryRead::default()
        })
    }
}

#[test]
fn switches_live_profiles_and_rejects_stale_or_unowned_actions() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(1));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Profiles {
        current: current.clone(),
        bound: None,
        block: None,
    });
    let mut session: Session = Session::new(fake, backends);
    wait_until("profile list", || {
        session.snapshot().slices.data.profile.available == vec![1, 2]
    });
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    let first = session.snapshot().slices.data.profile.clone();
    assert_eq!((first.mode, first.id), (ProfileMode::Live, Some(1)));
    current.store(2, Ordering::SeqCst);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    let second = session.snapshot().slices.data.profile.clone();
    assert_eq!((second.mode, second.id), (ProfileMode::Live, Some(2)));
    assert_ne!(first.generation, second.generation);
    let id = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation: first.generation,
        action: Box::new(DataIntent::Refresh),
    }));
    assert!(matches!(session.finish(id), Outcome::Failed(_)));
    current.store(1, Ordering::SeqCst);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    assert_eq!(session.snapshot().slices.data.profile.id, Some(1));
    current.store(0, Ordering::SeqCst);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert!(matches!(session.finish(id), Outcome::Failed(_)));
    let status = session.snapshot().slices.data.profile.clone();
    assert_eq!((status.mode, status.id), (ProfileMode::Waiting, None));
    let id = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation: status.generation,
        action: Box::new(DataIntent::Refresh),
    }));
    assert!(matches!(session.finish(id), Outcome::Failed(_)));
}

#[test]
fn login_sync_logout_and_saved_selection_use_ordered_observations() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(1));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Profiles {
        current: current.clone(),
        bound: None,
        block: None,
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(runtime::Observation::AccountLogin));
    wait_until("live account", || {
        session.snapshot().slices.data.profile.id == Some(1)
    });
    current.store(2, Ordering::SeqCst);
    assert!(sink.send(runtime::Observation::InventoryVerificationRequired));
    assert!(sink.send(runtime::Observation::InventorySynced));
    wait_until("switched account", || {
        session.snapshot().slices.data.profile.id == Some(2)
    });
    assert!(sink.send(runtime::Observation::AccountLogout));
    wait_until("logout", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Waiting
    });
    assert!(sink.send(runtime::Observation::TradeCompleted(
        runtime_api::CompletedTrade {
            at: 1_700_000_000,
            uptime_ms: 10,
            partner: "synthetic".into(),
            offered: vec![],
            received: vec![],
        }
    )));
    session.settle();
    assert_eq!(
        session.snapshot().slices.data.profile.mode,
        ProfileMode::Waiting
    );
    assert_eq!(
        session.snapshot().slices.collection.inventory,
        runtime::collection::RefreshState::Idle
    );
    let generation = session.snapshot().slices.data.profile.generation;
    let id = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::SelectProfile(1)),
    }));
    assert_eq!(session.finish(id), Outcome::Done);
    assert_eq!(
        session.snapshot().slices.data.profile.mode,
        ProfileMode::Saved
    );
    let generation = session.snapshot().slices.data.profile.generation;
    let id = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::RemoveManual("synthetic".into())),
    }));
    assert!(matches!(session.finish(id), Outcome::Failed(_)));
}

#[test]
fn activation_waits_for_old_profile_write_without_blocking_core() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(1));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Profiles {
        current: current.clone(),
        bound: None,
        block: Some(block.clone()),
    });
    let mut session: Session = Session::new(fake, backends);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    let generation = session.snapshot().slices.data.profile.generation;
    let trade = runtime::data::Trade {
        id: String::new(),
        at: 1_700_000_000,
        kind: runtime::data::TradeKind::Sale,
        item: "synthetic".into(),
        quantity: 1,
        platinum: 10,
        partner: None,
        source: "manual".into(),
        category: "test".into(),
    };
    let old_write = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::Record(trade)),
    }));
    wait_until("old write entered", || block.entered.load(Ordering::SeqCst));
    current.store(2, Ordering::SeqCst);
    let switch = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("withdraw old profile", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Verifying
    });
    session.settle();
    assert_eq!(session.snapshot().slices.data.profile.id, None);
    block.release.store(true, Ordering::SeqCst);
    assert_eq!(session.finish(switch), Outcome::Done);
    assert!(matches!(session.finish(old_write), Outcome::Failed(_)));
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
}

fn held_trade() -> runtime::data::Trade {
    runtime::data::Trade {
        id: String::new(),
        at: 1_700_000_000,
        kind: runtime::data::TradeKind::Sale,
        item: "synthetic".into(),
        quantity: 1,
        platinum: 10,
        partner: None,
        source: "manual".into(),
        category: "test".into(),
    }
}

#[test]
fn saved_selection_waits_for_retired_write() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(1));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Profiles {
        current,
        bound: None,
        block: Some(block.clone()),
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    let generation = session.snapshot().slices.data.profile.generation;
    let write = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::Record(held_trade())),
    }));
    wait_until("old write entered", || block.entered.load(Ordering::SeqCst));
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(runtime::Observation::AccountLogout));
    wait_until("logout", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Waiting
    });
    let generation = session.snapshot().slices.data.profile.generation;
    let open = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::SelectProfile(2)),
    }));
    session.settle();
    assert_eq!(
        session.snapshot().slices.data.profile.mode,
        ProfileMode::Waiting
    );
    block.release.store(true, Ordering::SeqCst);
    assert_eq!(session.finish(open), Outcome::Done);
    assert!(matches!(session.finish(write), Outcome::Failed(_)));
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
    assert_eq!(
        session.snapshot().slices.data.profile.mode,
        ProfileMode::Saved
    );
}

#[test]
fn unexpected_new_alias_withdraws_old_before_waiting_for_write() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(1));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Profiles {
        current: current.clone(),
        bound: None,
        block: Some(block.clone()),
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    struct ReleaseOnDrop(Arc<Block>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release.store(true, Ordering::SeqCst);
        }
    }
    let _release = ReleaseOnDrop(block.clone());
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(id), Outcome::Done);
    let generation = session.snapshot().slices.data.profile.generation;
    let write = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::Record(held_trade())),
    }));
    wait_until("old write entered", || block.entered.load(Ordering::SeqCst));
    current.store(2, Ordering::SeqCst);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(runtime::Observation::InventoryVerificationRequired));
    wait_until("old preview displayed", || {
        session.snapshot().slices.data.refresh_preview
    });
    assert!(!session.snapshot().slices.collection.rows.is_empty());
    assert!(sink.send(runtime::Observation::InventorySynced));
    wait_until("new alias withdraws old while write blocked", || {
        let slices = session.snapshot().slices;
        slices.data.profile.mode == ProfileMode::Verifying
            && !slices.data.refresh_preview
            && slices.collection.rows.is_empty()
    });
    assert_eq!(session.snapshot().slices.data.profile.id, None);
    let stale = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::Refresh),
    }));
    assert!(matches!(session.finish(stale), Outcome::Failed(_)));
    block.release.store(true, Ordering::SeqCst);
    wait_until("new alias activates", || {
        session.snapshot().slices.data.profile.id == Some(2)
    });
    assert!(matches!(session.finish(write), Outcome::Failed(_)));
}

struct AutoProfiles {
    current: Arc<AtomicU32>,
    bound: Option<u32>,
    block: Option<Arc<Block>>,
}
impl InventoryBackend for AutoProfiles {
    fn manages_profiles(&self) -> bool {
        true
    }
    fn profile_id(&self) -> Option<u32> {
        self.bound
    }
    fn latest_saved_profile(&self, _: &CancelToken) -> Result<Option<u32>, BackendError> {
        if let Some(block) = &self.block {
            block.entered.store(true, Ordering::SeqCst);
            while !block.release.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Ok(Some(1))
    }
    fn open_saved_profile(&self, id: u32) -> Result<ProfileBinding, BackendError> {
        Ok(ProfileBinding(Arc::new(Self {
            current: self.current.clone(),
            bound: Some(id),
            block: None,
        })))
    }
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        if self.bound.is_none() {
            return Ok(InventoryRead::default());
        }
        Ok(InventoryRead {
            rows: vec![runtime::collection::CollectionRow {
                id: "synthetic-item".into(),
                name: "Synthetic Item".into(),
                quantity: 3,
                ..Default::default()
            }],
            meta: Some(local_store::SnapshotMeta::fake("synced").unwrap()),
            ..Default::default()
        })
    }
    fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
        let id = self.current.load(Ordering::SeqCst);
        if id == 0 {
            return Err(BackendError::Refused("unreadable"));
        }
        Ok(InventoryRead {
            profile: Some(self.open_saved_profile(id)?),
            ..InventoryRead::default()
        })
    }
}

#[test]
fn auto_restores_at_start_and_exit_and_preserves_failed_refresh() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let current = Arc::new(AtomicU32::new(0));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: current.clone(),
        bound: None,
        block: None,
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    stopped(&fake);
    wait_until("saved at startup", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Saved
    });
    let saved = session.snapshot();
    assert_eq!(saved.slices.collection.rows[0].id, "synthetic-item");
    assert!(saved.slices.collection.snapshot.is_some());
    assert!(!saved.slices.collection.live_read);
    assert!(!saved.slices.collection.snapshot_live);
    let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert!(matches!(session.finish(id), Outcome::Failed(_)));
    assert_eq!(session.snapshot().slices.data.profile.id, Some(1));
    assert_eq!(
        session.snapshot().slices.collection.rows[0].id,
        "synthetic-item"
    );
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    current.store(2, Ordering::SeqCst);
    assert!(sink.send(runtime::Observation::GameProcess { running: true }));
    assert!(sink.send(runtime::Observation::AccountLogin));
    wait_until("live", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Live
    });
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
    assert!(sink.send(runtime::Observation::GameProcess { running: false }));
    wait_until("saved after exit", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Saved
    });
    assert_eq!(session.snapshot().slices.data.profile.id, Some(1));
    assert_eq!(
        session.snapshot().slices.collection.rows[0].id,
        "synthetic-item"
    );
}

#[test]
fn login_retires_delayed_automatic_open() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: Arc::new(AtomicU32::new(2)),
        bound: None,
        block: Some(block.clone()),
    });
    let session: Session = Session::new(fake.clone(), backends);
    stopped(&fake);
    wait_until("auto open entered", || block.entered.load(Ordering::SeqCst));
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(runtime::Observation::AccountLogin));
    wait_until("verifying", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Verifying
    });
    block.release.store(true, Ordering::SeqCst);
    wait_until("live after retired open", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Live
    });
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
}

#[test]
fn explicit_selection_supersedes_delayed_automatic_open() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: Arc::new(AtomicU32::new(0)),
        bound: None,
        block: Some(block.clone()),
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    stopped(&fake);
    wait_until("auto open entered", || block.entered.load(Ordering::SeqCst));
    let generation = session.snapshot().slices.data.profile.generation;
    let select = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::SelectProfile(2)),
    }));
    wait_until("selection withdraws automatic open", || {
        session.snapshot().slices.data.profile.generation != generation
    });
    block.release.store(true, Ordering::SeqCst);
    assert_eq!(session.finish(select), Outcome::Done);
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
}

#[test]
fn full_reenable_restores_saved_profile() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: Arc::new(AtomicU32::new(0)),
        bound: None,
        block: None,
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    stopped(&fake);
    wait_until("saved startup", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Saved
    });
    let down = session
        .runtime
        .dispatch(runtime::access::AccessIntent::SetAccessMode(
            AccessMode::Companion,
        ));
    assert_eq!(session.finish(down), Outcome::Done);
    assert_ne!(
        session.snapshot().slices.data.profile.mode,
        ProfileMode::Saved
    );
    let up = session
        .runtime
        .dispatch(runtime::access::AccessIntent::SetAccessMode(
            AccessMode::Full,
        ));
    assert_eq!(session.finish(up), Outcome::Done);
    stopped(&fake);
    wait_until("saved on Full reenable", || {
        session.snapshot().slices.data.profile.mode == ProfileMode::Saved
    });
    assert_eq!(
        session.snapshot().slices.collection.rows[0].id,
        "synthetic-item"
    );
}

fn stopped(fake: &FakeBackend) {
    wait_until("active monitor for presence", || {
        fake.monitor_sinks()
            .iter()
            .rev()
            .any(|sink| sink.send(runtime::Observation::GameProcess { running: false }))
    });
}

#[test]
fn first_running_observation_never_opens_saved_profile() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let block = Arc::new(Block::default());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: Arc::new(AtomicU32::new(0)),
        bound: None,
        block: Some(block.clone()),
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    session.settle();
    assert!(!block.entered.load(Ordering::SeqCst));
    assert!(session.snapshot().slices.collection.rows.is_empty());
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    assert!(
        fake.monitor_sinks()
            .pop()
            .unwrap()
            .send(runtime::Observation::GameProcess { running: true })
    );
    wait_until("running observed", || {
        session.snapshot().slices.health.game_running
    });
    session.settle();
    assert!(!block.entered.load(Ordering::SeqCst));
    assert!(session.snapshot().slices.collection.rows.is_empty());
}

#[test]
fn initial_stopped_observation_preserves_explicit_selection() {
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(AutoProfiles {
        current: Arc::new(AtomicU32::new(0)),
        bound: None,
        block: None,
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    let generation = session.snapshot().slices.data.profile.generation;
    let select = session.runtime.dispatch(Intent::Data(DataIntent::Scoped {
        generation,
        action: Box::new(DataIntent::SelectProfile(2)),
    }));
    stopped(&fake);
    assert_eq!(session.finish(select), Outcome::Done);
    session.settle();
    assert_eq!(session.snapshot().slices.data.profile.id, Some(2));
}

#[test]
fn repeated_manual_refresh_keeps_the_existing_managed_read() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    struct HeldProfiles {
        calls: Arc<AtomicUsize>,
        entered: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
        current: Arc<AtomicU32>,
    }
    impl InventoryBackend for HeldProfiles {
        fn manages_profiles(&self) -> bool {
            true
        }
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                if cancel.is_cancelled() {
                    return Err(BackendError::Cancelled);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Ok(InventoryRead {
                profile: Some(ProfileBinding(Arc::new(Profiles {
                    current: self.current.clone(),
                    bound: Some(1),
                    block: None,
                }))),
                ..InventoryRead::default()
            })
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    struct ReleaseOnDrop(Arc<AtomicBool>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let _release = ReleaseOnDrop(release.clone());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(HeldProfiles {
        calls: calls.clone(),
        entered: entered.clone(),
        release: release.clone(),
        current: Arc::new(AtomicU32::new(1)),
    });
    let mut session: Session = Session::new(fake, backends);
    let original = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("held inventory read", || entered.load(Ordering::SeqCst));
    let before = session.snapshot().slices.data.profile.generation;
    let second = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert!(matches!(session.finish(second), Outcome::Failed(_)));
    assert_eq!(session.snapshot().slices.data.profile.generation, before);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release.store(true, Ordering::SeqCst);
    assert_eq!(session.finish(original), Outcome::Done);
    assert_eq!(session.snapshot().slices.data.profile.id, Some(1));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn game_sync_refreshes_a_pending_trade_batch() {
    use std::sync::atomic::AtomicUsize;
    struct Counting {
        fake: Arc<FakeBackend>,
        calls: Arc<AtomicUsize>,
    }
    impl InventoryBackend for Counting {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.fake.load_saved()
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.fake.acquire_inventory(cancel)
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Counting {
        fake: fake.clone(),
        calls: calls.clone(),
    });
    fake.hold_inventory(true);
    struct ReleaseOnDrop(Arc<FakeBackend>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.hold_inventory(false);
        }
    }
    let _release = ReleaseOnDrop(fake.clone());
    let session: Session = Session::new(fake.clone(), backends);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    assert!(sink.send(runtime::Observation::TradeCompleted(
        runtime_api::CompletedTrade {
            at: 0,
            uptime_ms: 1,
            partner: "synthetic".into(),
            offered: vec![],
            received: vec![],
        }
    )));
    assert!(sink.send(runtime::Observation::GameProcess { running: true }));
    wait_until("trade observed", || {
        session.snapshot().slices.health.game_running
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_ne!(
        session.snapshot().slices.collection.inventory,
        runtime::collection::RefreshState::Running
    );
    assert!(sink.send(runtime::Observation::InventorySynced));
    wait_until("inventory starts", || fake.inventory_running() == 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    fake.hold_inventory(false);
    wait_until("inventory finishes", || {
        session.snapshot().slices.collection.inventory != runtime::collection::RefreshState::Running
    });
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn trade_and_sync_after_a_read_starts_require_a_new_read() {
    use std::sync::atomic::AtomicUsize;
    struct Counting {
        fake: Arc<FakeBackend>,
        calls: Arc<AtomicUsize>,
    }
    impl InventoryBackend for Counting {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.fake.load_saved()
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.fake.acquire_inventory(cancel)
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Counting {
        fake: fake.clone(),
        calls: calls.clone(),
    });
    fake.hold_inventory(true);
    struct ReleaseOnDrop(Arc<FakeBackend>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.hold_inventory(false);
        }
    }
    let _release = ReleaseOnDrop(fake.clone());
    let mut session: Session = Session::new(fake.clone(), backends);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    let first = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("first inventory starts", || fake.inventory_running() == 1);
    assert!(sink.send(runtime::Observation::TradeCompleted(
        runtime_api::CompletedTrade {
            at: 1,
            uptime_ms: 1,
            partner: "synthetic".into(),
            offered: vec![],
            received: vec![],
        }
    )));
    assert!(sink.send(runtime::Observation::InventorySynced));
    assert!(sink.send(runtime::Observation::GameProcess { running: true }));
    wait_until("sync observed", || {
        session.snapshot().slices.health.game_running
    });
    fake.hold_inventory(false);
    wait_until("newer inventory finishes", || {
        calls.load(Ordering::SeqCst) >= 2
            && session.snapshot().slices.collection.inventory
                != runtime::collection::RefreshState::Running
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(matches!(session.finish(first), Outcome::Failed(_)));
}

#[test]
fn three_distinct_trades_trigger_one_read_and_replays_leave_fresh_stock_alone() {
    use std::sync::atomic::AtomicUsize;
    struct Counting {
        fake: Arc<FakeBackend>,
        calls: Arc<AtomicUsize>,
    }
    impl InventoryBackend for Counting {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.fake.load_saved()
        }
        fn acquire_inventory(&self, cancel: &CancelToken) -> Result<InventoryRead, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.fake.acquire_inventory(cancel)
        }
    }
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    fake.set_game_read(InventoryRead {
        rows: vec![runtime::collection::CollectionRow {
            id: "synthetic-item".into(),
            name: "Synthetic".into(),
            quantity: 3,
            ..Default::default()
        }],
        meta: Some(local_store::SnapshotMeta::fake("synced").unwrap()),
        ..InventoryRead::default()
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(Counting {
        fake: fake.clone(),
        calls: calls.clone(),
    });
    let mut session: Session = Session::new(fake.clone(), backends);
    let initial = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    assert_eq!(session.finish(initial), Outcome::Done);
    assert!(session.snapshot().slices.collection.snapshot_live);
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    let sink = fake.monitor_sinks().pop().unwrap();
    let trade = |uptime_ms| {
        runtime::Observation::TradeCompleted(runtime_api::CompletedTrade {
            at: 1,
            uptime_ms,
            partner: "synthetic".into(),
            offered: vec![],
            received: vec![],
        })
    };
    let marker = |text| {
        runtime::Observation::LogMonitor(runtime::BackendHealth::new(
            runtime::HealthState::Ready,
            text,
        ))
    };
    assert!(sink.send(trade(1)));
    assert!(sink.send(trade(1)));
    assert!(sink.send(trade(2)));
    assert!(sink.send(marker("first two")));
    wait_until("first two trades processed", || {
        session.snapshot().slices.health.log_monitor.message == "first two"
    });
    let collection = session.snapshot().slices.collection.clone();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_ne!(
        collection.inventory,
        runtime::collection::RefreshState::Running
    );
    assert!(!collection.snapshot_live);
    assert_eq!(collection.rows[0].id, "synthetic-item");
    assert!(sink.send(trade(3)));
    wait_until("third trade refresh", || {
        calls.load(Ordering::SeqCst) == 2 && session.snapshot().slices.collection.snapshot_live
    });
    assert!(sink.send(trade(3)));
    assert!(sink.send(marker("replay processed")));
    wait_until("replay processed", || {
        session.snapshot().slices.health.log_monitor.message == "replay processed"
    });
    assert!(session.snapshot().slices.collection.snapshot_live);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
