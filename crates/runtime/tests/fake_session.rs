//! Fake-session behavior through the public API.
use crate::wait::wait_until;

use std::sync::Arc;

use local_store::{SnapshotInstant, SnapshotMeta};
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::{
    CollectionIntent, CollectionRow, CollectionSlice, InventoryRead, fake_session,
};
use runtime::fake::FakeBackend;
use runtime::{BackendError, HealthSlice, HealthState, Intent, IntentError, Outcome};
use warframe_domain::Category;

struct SessionKind;
type Session = crate::session::Session<SessionKind>;

impl Session {
    fn start(mode: Option<AccessMode>) -> Self {
        let mut fake = FakeBackend::new();
        if let Some(mode) = mode {
            fake = fake.with_setup(PersistedSetup {
                mode,
                preferences: Preferences::default(),
            });
        }
        let fake = Arc::new(fake);
        let backends = fake.backends();
        Self::new(fake, backends)
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        let outcome = self.finish(id);
        self.runtime.flush().unwrap();
        outcome
    }

    fn collection(&self) -> Arc<CollectionSlice> {
        Arc::clone(&self.runtime.snapshot().slices.collection)
    }

    fn health(&self) -> Arc<HealthSlice> {
        Arc::clone(&self.runtime.snapshot().slices.health)
    }

    fn load_fake(&mut self) {
        assert_eq!(self.run(CollectionIntent::LoadFakeSession), Outcome::Done);
    }
}

fn names(rows: &[CollectionRow]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

fn live_read(rows: Vec<CollectionRow>) -> InventoryRead {
    InventoryRead {
        rows,
        meta: Some(
            SnapshotMeta::new(
                SnapshotInstant::parse_rfc_3339("2026-07-24T09:30:00Z").unwrap(),
                "live-build".to_owned(),
                "game-log".to_owned(),
            )
            .unwrap(),
        ),
        ..InventoryRead::default()
    }
}

fn braton() -> CollectionRow {
    CollectionRow {
        id: "braton".into(),
        name: "Braton".into(),
        quantity: 1,
        category: Some(Category::Weapon),
        ..CollectionRow::default()
    }
}

#[test]
fn the_fake_session_is_deterministic_and_ranks_like_the_domain() {
    let mut first = Session::start(Some(AccessMode::Companion));
    first.load_fake();
    let mut second = Session::start(Some(AccessMode::Full));
    second.load_fake();

    for session in [&first, &second] {
        let collection = session.collection();
        assert_eq!(collection.total_entries, 6);
        assert_eq!(collection.rows.len(), 6);
        assert_eq!(
            names(&collection.rows),
            [
                "braton",
                "lex-prime-receiver",
                "lith-a1",
                "rhino",
                "saryn-prime-chassis",
                "serration"
            ]
        );
        assert!(collection.rows.iter().any(|row| row.mastered));
        assert!(collection.snapshot.as_ref().unwrap().is_fake());
        assert_eq!(session.health().game_reader.state, HealthState::Ready);
    }
    assert_eq!(first.collection().rows, second.collection().rows);
    assert_eq!(first.collection().totals, second.collection().totals);
}

#[test]
fn every_access_mode_may_load_it_because_it_reads_nothing_from_the_game() {
    for mode in [AccessMode::Companion, AccessMode::Overlay, AccessMode::Full] {
        let mut session = Session::start(Some(mode));
        session.load_fake();
        assert_eq!(session.collection().total_entries, 6, "{mode:?}");
    }
    // An unconfigured runtime is Companion.
    let mut session = Session::start(None);
    session.load_fake();
    assert_eq!(session.collection().total_entries, 6);
}

#[test]
fn loading_it_twice_changes_nothing_the_second_time() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.load_fake();
    let before = (session.collection(), session.health());

    session.load_fake();

    assert_eq!(*session.collection(), *before.0);
    assert_eq!(*session.health(), *before.1);
}

#[test]
fn the_fake_reader_row_and_the_missing_integrations_say_so() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.load_fake();

    let health = session.health();
    assert_eq!(health.game_reader.state, HealthState::Ready);
    assert_eq!(
        health.game_reader.message,
        "Deterministic fake inventory loaded"
    );
    assert_eq!(health.game_reader.last_success, Some(946684800));
    for (row, message) in [
        (&health.capture, "Fake session; capture not connected"),
        (&health.catalog, "Fake session; live catalog not connected"),
        (&health.market, "Fake session; live market not connected"),
    ] {
        assert_eq!(row.state, HealthState::Degraded, "{message}");
        assert_eq!(row.message, message);
        assert_eq!(row.last_success, None);
    }
    assert!(health.acquisition_stages.is_empty());
}

#[test]
fn a_row_the_mode_switched_off_stays_off() {
    let mut session = Session::start(Some(AccessMode::Companion));
    assert_eq!(session.health().capture.state, HealthState::Off);

    session.load_fake();

    assert_eq!(session.health().capture.state, HealthState::Off);
    assert_eq!(session.health().catalog.state, HealthState::Degraded);
}

#[test]
fn a_live_snapshot_replaces_the_fake_reader_metadata() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.load_fake();
    session.fake.set_game_read(live_read(vec![braton()]));

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );

    let health = session.health();
    assert_eq!(health.game_reader.state, HealthState::Ready);
    assert_eq!(health.game_reader.last_success, Some(1784885400));
    assert!(health.game_reader.message.contains("game-log"));
    assert!(!health.game_reader.message.contains("fake"));
    // The catalogue row is rewritten by every read; a read that brought none says so.
    assert_eq!(health.catalog.message, "Catalog status unavailable");
    for row in [&health.capture, &health.market] {
        assert_ne!(row.state, HealthState::Degraded, "{}", row.message);
        assert!(!row.message.contains("Fake session"), "{}", row.message);
    }
}

#[test]
fn a_second_snapshot_authoritatively_replaces_the_fake_collection() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.load_fake();
    session.fake.set_game_read(live_read(vec![braton()]));

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );

    let collection = session.collection();
    assert_eq!(collection.total_entries, 1);
    assert_eq!(names(&collection.rows), ["braton"]);
    assert_eq!(collection.rows[0].quantity, 1);
    assert!(!collection.snapshot.as_ref().unwrap().is_fake());
}

#[test]
fn it_is_refused_while_an_inventory_read_runs_and_works_after() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.fake.hold_inventory(true);
    let read = session.runtime.dispatch(CollectionIntent::RefreshInventory);
    wait_until("the read to start", || {
        session.fake.inventory_running() == 1
    });

    let outcome = session.run(CollectionIntent::LoadFakeSession);
    assert!(
        matches!(
            outcome,
            Outcome::Failed(IntentError::Backend(BackendError::Refused(_)))
        ),
        "{outcome:?}"
    );
    assert_eq!(session.collection().total_entries, 0);

    session.fake.hold_inventory(false);
    let _ = session.finish(read);
    session.load_fake();
    assert_eq!(session.collection().total_entries, 6);
}

#[test]
fn the_inventory_the_module_exports_matches_what_the_session_loads() {
    let mut session = Session::start(Some(AccessMode::Full));
    session.load_fake();

    let expected = fake_session::inventory();
    let mut loaded: Vec<_> = session.collection().rows.to_vec();
    let mut built = expected.rows;
    loaded.sort_by(|a, b| a.id.cmp(&b.id));
    built.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(
        loaded
            .iter()
            .map(|row| (&row.id, row.quantity, row.mastered, row.equipped))
            .collect::<Vec<_>>(),
        built
            .iter()
            .map(|row| (&row.id, row.quantity, row.mastered, row.equipped))
            .collect::<Vec<_>>()
    );
}
