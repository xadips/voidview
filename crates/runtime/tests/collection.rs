//! Collection behavior through the public runtime API and fake backends.
use crate::setup::setup;
use crate::wait::wait_until;

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use local_store::{SnapshotInstant, SnapshotMeta};
use runtime::access::{AccessIntent, AccessMode};
use runtime::collection::{
    CatalogRead, ChecklistGroup, CollectionIntent, CollectionQuery, CollectionRow, InventoryRead,
    ItemKind, MasteryFilter, Ownership, PAGE_SIZE, RelicCatalogRead, Sort,
};
use runtime::fake::FakeBackend;
use runtime::{BackendError, HealthState, Intent, IntentError, IntentId, Outcome, SliceId};
use warframe_acquisition::{
    CatalogIndex, CatalogLoadSource, InventoryJsonDecoder, PriceLookup, PriceTable,
    RelicRewardIndex, civil_date,
};
use warframe_domain::{CatalogItem, Category, InventoryEntry, ItemId};

const NOW: u64 = 1_785_000_000;
const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;

const PARIS_STRING: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString";
const BRATON: &str = "/Lotus/Weapons/Tenno/Rifle/Braton";
const ALERTIUM: &str = "/Lotus/Types/Items/MiscItems/Alertium";

#[test]
fn saved_mastery_and_relic_evidence_is_restored_only_in_full_mode() {
    use std::collections::BTreeMap;
    use warframe_acquisition::{MasteryEvidence, MasteryFacts};

    let mut inventory = saved(vec![
        row(BRATON, "Braton", Category::Weapon, 1),
        row(
            "/Lotus/Types/Game/Projections/test",
            "Relic",
            Category::Relic,
            3,
        ),
    ]);
    inventory.saved_audit_id = Some(17);
    let facts = MasteryFacts::from_parts([(BRATON.to_owned(), 450_000)].into(), BTreeMap::new());
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(catalog(DUCAT_CATALOG))
        .with_saved_read(inventory);
    fake.set_saved_facts(Some((17, facts)));
    let mut session = Session::start(fake);
    wait_until("saved account facts", || {
        session
            .collection()
            .saved_mastery_helper_holdings
            .as_ref()
            .is_some_and(|held| held.facts.xp(BRATON) == 450_000)
    });
    let snapshot = session.snapshot();
    let collection = &snapshot.slices.collection;
    assert!(!collection.checklist_verified);
    assert!(collection.mastery_helper_holdings.is_none());
    assert_eq!(
        collection
            .saved_mastery_helper_holdings
            .as_ref()
            .unwrap()
            .facts
            .xp(BRATON),
        450_000
    );
    assert_eq!(
        snapshot.slices.mastery.marks.evidence(),
        MasteryEvidence::Saved
    );
    let relics = collection.saved_relic_holdings.as_ref().unwrap();
    assert_eq!(relics.rows[0].quantity, 3);
    assert!(!relics.absence_known);

    session.query(CollectionQuery {
        catalogue: true,
        search: "Braton".into(),
        ..Default::default()
    });
    assert_eq!(
        by_id(&session.collection().rows, BRATON).checklist_mastery,
        runtime::collection::ChecklistMastery::Mastered
    );
    session.set_mode(AccessMode::Companion);
    assert!(session.collection().saved_mastery_helper_holdings.is_none());
    assert!(session.collection().saved_relic_holdings.is_none());
    session.set_mode(AccessMode::Full);
    wait_until("saved account facts after Full", || {
        session
            .collection()
            .saved_mastery_helper_holdings
            .as_ref()
            .is_some_and(|held| held.facts.xp(BRATON) == 450_000)
    });
}

#[test]
fn game_loss_withdraws_live_holdings_until_a_successful_refresh() {
    let mut read = saved(vec![row(
        "/Lotus/Types/Game/Projections/test",
        "Relic",
        Category::Relic,
        3,
    )]);
    read.facts = Some(Default::default());
    let fake = FakeBackend::new().with_setup(setup(AccessMode::Full));
    fake.set_game_read(read);
    let mut session = Session::start(fake);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.collection().relic_holdings.is_some());
    assert!(session.collection().mastery_helper_holdings.is_some());
    wait_until("monitor", || !session.fake.monitor_sinks().is_empty());
    assert!(
        session
            .fake
            .monitor_sinks()
            .last()
            .unwrap()
            .send(runtime::Observation::GameProcess { running: false })
    );
    wait_until("saved relics", || {
        session.collection().saved_relic_holdings.is_some()
    });
    assert!(session.collection().relic_holdings.is_none());
    assert!(session.collection().mastery_helper_holdings.is_none());
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.collection().relic_holdings.is_some());
    assert!(session.collection().mastery_helper_holdings.is_some());
    assert!(session.collection().saved_relic_holdings.is_none());
}

#[test]
fn superseded_inventory_read_is_not_persisted() {
    use runtime::collection::InventoryBackend;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Probe {
        fake: Arc<FakeBackend>,
        writes: AtomicUsize,
    }
    impl InventoryBackend for Probe {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            self.fake.load_saved()
        }
        fn acquire_inventory(
            &self,
            cancel: &runtime::CancelToken,
        ) -> Result<InventoryRead, BackendError> {
            self.fake.acquire_inventory(cancel)
        }
        fn save_accepted_inventory(
            &self,
            _snapshot: warframe_domain::InventorySnapshot,
            _meta: SnapshotMeta,
            _facts: Option<warframe_acquisition::MasteryFacts>,
            _revision: u64,
        ) -> Result<bool, BackendError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }
    let mut read = saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]);
    let item = CatalogItem::new(ItemId::new(BRATON).unwrap(), "Braton", Category::Weapon).unwrap();
    read.pending_snapshot = Some(
        warframe_domain::InventorySnapshot::coherent(vec![InventoryEntry::new(item, 1)]).unwrap(),
    );
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    fake.set_game_read(read);
    let probe = Arc::new(Probe {
        fake: fake.clone(),
        writes: AtomicUsize::new(0),
    });
    let mut backends = fake.backends();
    backends.inventory = probe.clone();
    let mut session = Session::new(fake.clone(), backends);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    wait_until("initial accepted write", || {
        probe.writes.load(Ordering::SeqCst) == 1
    });
    wait_until("monitor", || !fake.monitor_sinks().is_empty());
    fake.hold_inventory(true);
    let intent = session.dispatch(CollectionIntent::RefreshInventory);
    wait_until("in-flight inventory", || fake.inventory_running() == 1);
    assert!(
        fake.monitor_sinks()
            .last()
            .unwrap()
            .send(runtime::Observation::GameReplaced)
    );
    wait_until("game replacement", || !session.collection().snapshot_live);
    fake.hold_inventory(false);
    assert_eq!(
        session.finish(intent),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(probe.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    wait_until("replacement accepted write", || {
        probe.writes.load(Ordering::SeqCst) == 2
    });
}

#[test]
fn full_mode_reload_reassociates_a_successfully_saved_live_scan() {
    use runtime::collection::InventoryBackend;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use warframe_acquisition::MasteryFacts;
    struct Store {
        fake: Arc<FakeBackend>,
        saved: Mutex<(InventoryRead, Option<MasteryFacts>)>,
    }
    impl InventoryBackend for Store {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(self.saved.lock().unwrap().0.clone())
        }
        fn load_saved_facts(&self) -> Result<Option<(i64, MasteryFacts)>, BackendError> {
            Ok(self.saved.lock().unwrap().1.clone().map(|facts| (5, facts)))
        }
        fn acquire_inventory(
            &self,
            cancel: &runtime::CancelToken,
        ) -> Result<InventoryRead, BackendError> {
            self.fake.acquire_inventory(cancel)
        }
        fn save_accepted_inventory(
            &self,
            snapshot: warframe_domain::InventorySnapshot,
            meta: SnapshotMeta,
            facts: Option<MasteryFacts>,
            _revision: u64,
        ) -> Result<bool, BackendError> {
            *self.saved.lock().unwrap() = (
                InventoryRead {
                    rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
                    meta: Some(meta),
                    saved_audit_id: Some(5),
                    ..Default::default()
                },
                facts,
            );
            Ok(true)
        }
    }
    let item = CatalogItem::new(ItemId::new(BRATON).unwrap(), "Braton", Category::Weapon).unwrap();
    let snapshot =
        warframe_domain::InventorySnapshot::coherent(vec![InventoryEntry::new(item, 1)]).unwrap();
    let mut read = saved(snapshot.entries().iter().map(CollectionRow::from).collect());
    read.pending_snapshot = Some(snapshot);
    read.facts = Some(MasteryFacts::from_parts(
        [(BRATON.to_owned(), 450_000)].into(),
        BTreeMap::new(),
    ));
    let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    fake.set_game_read(read);
    let store = Arc::new(Store {
        fake: fake.clone(),
        saved: Mutex::new((InventoryRead::default(), None)),
    });
    let mut backends = fake.backends();
    backends.inventory = store.clone();
    let mut session = Session::new(fake, backends);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.set_mode(AccessMode::Companion);
    session.set_mode(AccessMode::Full);
    wait_until("saved facts after mode restore", || {
        session
            .collection()
            .saved_mastery_helper_holdings
            .as_ref()
            .is_some_and(|held| held.facts.xp(BRATON) == 450_000)
    });
    assert!(session.collection().mastery_helper_holdings.is_none());
}

#[test]
fn companion_weapon_mastery_reaches_checklist_and_helper() {
    use runtime::collection::ChecklistMastery;
    use runtime::mastery_helper;

    const AKATEN: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetMeleeWeaponPS";
    let index = catalog(br#"[
        {"uniqueName":"/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetMeleeWeaponPS","name":"Akaten","type":"Companion Weapon","category":"Primary","masterable":true}
    ]"#);
    let inventory = |xp: u32| {
        let payload = serde_json::json!({
            "LastInventorySync": 1,
            "SentinelWeapons": [{"ItemType": AKATEN}],
            "XPInfo": [{"ItemType": AKATEN, "XP": xp}]
        });
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&index)
            .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        InventoryRead {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Some(facts),
            ..Default::default()
        }
    };
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(index.clone());
    fake.set_game_read(inventory(449_999));
    let mut session = Session::start(fake);
    session.query(CollectionQuery {
        catalogue: true,
        search: "Akaten".into(),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let before = session.snapshot();
    let card = by_id(&before.slices.collection.rows, AKATEN);
    assert_eq!(card.category, Some(Category::Weapon));
    assert_eq!(card.checklist_group, ChecklistGroup::OtherWeapons);
    assert_eq!(card.checklist_mastery, ChecklistMastery::Unmastered);
    let suggestions = mastery_helper::query(
        &before.slices.mastery,
        &index,
        None,
        before.slices.collection.mastery_helper_holdings.as_ref(),
        None,
    );
    let akaten = suggestions.iter().find(|item| item.path == AKATEN).unwrap();
    assert_eq!(akaten.rank, Some(29));
    assert_eq!(akaten.remaining, Some(100));

    session.fake.set_game_read(inventory(550_000));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let after = session.snapshot();
    assert_eq!(
        by_id(&after.slices.collection.rows, AKATEN).checklist_mastery,
        ChecklistMastery::Mastered
    );
    let suggestions = mastery_helper::query(
        &after.slices.mastery,
        &index,
        None,
        after.slices.collection.mastery_helper_holdings.as_ref(),
        None,
    );
    assert!(suggestions.iter().all(|item| item.path != AKATEN));
    session.query(CollectionQuery {
        catalogue: true,
        search: "Akaten".into(),
        mastery: MasteryFilter::Mastered,
        ..Default::default()
    });
    assert_eq!(ids(&session.collection().rows), [AKATEN]);
    session.query(CollectionQuery {
        catalogue: true,
        search: "Akaten".into(),
        mastery: MasteryFilter::Unmastered,
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 0);
}

const DUCAT_CATALOG: &[u8] = br#"[
  {"uniqueName":"/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow","name":"Paris Prime","type":"Bow","category":"Primary",
   "components":[{"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/PrimeBowString","name":"String","tradable":true,"ducats":15,"primeSellingPrice":15}]},
  {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true,"imageName":"Braton.png"}
]"#;

const RELICS: &[u8] = br#"[{"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze","rewards":[{"item":{"name":"Lex Prime Barrel"}}]}]"#;

const DUMP: &str = r#"{
    "Serration": [{"order_type":"sell","median":50.0,"volume":12}],
    "Mirage Prime Systems Blueprint": [{"order_type":"sell","median":20.0,"volume":9}]
}"#;

fn catalog(json: &[u8]) -> Arc<CatalogIndex> {
    Arc::new(CatalogIndex::from_wfcd_json(json).expect("catalog parses"))
}

fn table(dump: &str) -> PriceTable {
    PriceTable::from_dump_json(dump.as_bytes(), "2026-07-27").expect("fixture parses")
}

/// A dump checked at the fake clock time.
fn current_table(dump: &str) -> PriceTable {
    let mut table = PriceTable::from_dump_json(dump.as_bytes(), &civil_date(NOW)).unwrap();
    table.set_fetched_unix(NOW);
    table
}

fn row(id: &str, name: &str, category: Category, quantity: u32) -> CollectionRow {
    CollectionRow {
        id: id.into(),
        name: name.into(),
        quantity,
        category: Some(category),
        ..CollectionRow::default()
    }
}

fn ranked(id: &str, name: &str, quantity: u32, rank: u32) -> CollectionRow {
    CollectionRow {
        rank: Some(rank),
        max_rank: Some(10),
        ..row(id, name, Category::Mod, quantity)
    }
}

fn saved(rows: Vec<CollectionRow>) -> InventoryRead {
    InventoryRead {
        rows,
        meta: Some(SnapshotMeta::fake("synced").expect("meta")),
        ..InventoryRead::default()
    }
}

fn ids(rows: &[CollectionRow]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

fn by_id<'a>(rows: &'a [CollectionRow], id: &str) -> &'a CollectionRow {
    rows.iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{id} is on the page"))
}

struct SessionKind;
type Session = crate::session::Session<SessionKind>;

impl Session {
    fn start(fake: FakeBackend) -> Self {
        let fake = Arc::new(fake);
        let backends = fake.backends();
        Self::new(fake, backends)
    }

    fn collection(&self) -> Arc<runtime::collection::CollectionSlice> {
        Arc::clone(&self.snapshot().slices.collection)
    }

    fn health(&self) -> Arc<runtime::HealthSlice> {
        Arc::clone(&self.snapshot().slices.health)
    }

    fn dispatch(&self, intent: impl Into<Intent>) -> IntentId {
        self.runtime.dispatch(intent)
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.dispatch(intent);
        let outcome = self.finish(id);
        self.settle();
        outcome
    }

    fn query(&mut self, query: CollectionQuery) {
        assert_eq!(self.run(CollectionIntent::SetQuery(query)), Outcome::Done);
    }

    fn set_mode(&mut self, mode: AccessMode) {
        assert_eq!(self.run(AccessIntent::SetAccessMode(mode)), Outcome::Done);
    }

    /// Waits for the startup cache reads and whatever refresh they decide on to land: the three
    /// kinds have each been reported, and `fetches` of each kind have run.
    fn wait_for_item_data(&self, fetches: [usize; 3]) {
        wait_until("the item data policy", || {
            let health = self.health();
            let reported = health.prices.state != HealthState::Idle
                && health.catalog.state != HealthState::Idle
                && self.collection().relic_catalog.is_some();
            reported
                && [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices]
                    .iter()
                    .zip(fetches)
                    .all(|(kind, count)| self.fake.fetch_count(*kind) == count)
        });
    }

    /// Lets a decision that would start a worker run its course, so "nothing was fetched" means
    /// something.
    fn quiesce(&mut self) {
        self.settle();
        thread::sleep(Duration::from_millis(60));
        self.settle();
    }
}

fn all_item_data_fake() -> FakeBackend {
    FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_clock(NOW)
}

fn relic_index() -> RelicRewardIndex {
    RelicRewardIndex::from_wfcd_json(RELICS).expect("relics parse")
}

fn relic_read(fetched_unix: u64, source: CatalogLoadSource) -> RelicCatalogRead {
    RelicCatalogRead {
        index: Arc::new(relic_index()),
        source,
        fetched_unix,
        snapshot_date: None,
        requires_refresh: false,
    }
}

fn catalog_read(json: &[u8], fetched_unix: u64, source: CatalogLoadSource) -> CatalogRead {
    CatalogRead {
        index: Some(catalog(json)),
        source,
        fetched_unix,
        coverage: None,
    }
}

// ---- pages ----------------------------------------------------

fn numbered(count: usize) -> Vec<CollectionRow> {
    (0..count)
        .map(|i| {
            row(
                &format!("/item/{i:04}"),
                &format!("Item {i:04}"),
                Category::Mod,
                1,
            )
        })
        .collect()
}

#[test]
fn a_page_holds_48_rows_in_name_order_and_the_slice_counts_the_rest() {
    let session = Session::start(FakeBackend::new().with_saved_rows(numbered(106)));

    let slice = session.collection();

    assert_eq!(slice.rows.len(), PAGE_SIZE);
    assert_eq!(slice.rows[0].id, "/item/0000");
    assert_eq!(slice.rows[47].id, "/item/0047");
    assert_eq!(
        (slice.total_entries, slice.matching, slice.page_count),
        (106, 106, 3)
    );
    assert_eq!((slice.first_result(), slice.last_result()), (1, 48));
    assert_eq!(slice.query.page, 1);
}

#[test]
fn pages_are_the_expected_ranges_and_an_invalid_page_is_clamped() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(numbered(106)));
    let page = |page| CollectionQuery {
        page,
        ..CollectionQuery::default()
    };

    session.query(page(2));
    let slice = session.collection();
    assert_eq!(slice.rows[0].id, "/item/0048");
    assert_eq!((slice.first_result(), slice.last_result()), (49, 96));

    session.query(page(3));
    let slice = session.collection();
    assert_eq!(slice.rows.len(), 10);
    assert_eq!((slice.first_result(), slice.last_result()), (97, 106));

    session.query(page(999));
    let slice = session.collection();
    assert_eq!(slice.query.page, 3, "the page reported is the page shown");
    assert_eq!(slice.rows[0].id, "/item/0096");

    session.query(page(0));
    assert_eq!(session.collection().query.page, 1);
}

#[test]
fn changing_a_filter_or_the_sort_resets_the_page_and_changing_only_the_page_does_not() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(numbered(200)));
    let base = CollectionQuery::default();
    let on_page = |query: &CollectionQuery, page| CollectionQuery {
        page,
        ..query.clone()
    };
    session.query(on_page(&base, 3));
    assert_eq!(session.collection().query.page, 3);
    session.query(on_page(&base, 4));
    assert_eq!(session.collection().query.page, 4);

    for changed in [
        CollectionQuery {
            search: "item".into(),
            ..base.clone()
        },
        CollectionQuery {
            sort: Sort::QuantityDesc,
            ..base.clone()
        },
        CollectionQuery {
            category: Some(Category::Mod),
            ..base.clone()
        },
        CollectionQuery {
            min_price: 3,
            ..base.clone()
        },
    ] {
        session.query(on_page(&base, 1));
        session.query(on_page(&base, 4));
        assert_eq!(session.collection().query.page, 4);
        session.query(on_page(&changed, 4));
        assert_eq!(
            session.collection().query.page,
            1,
            "the page asked for is dropped when what it pages through changed: {changed:?}"
        );
    }

    session.query(on_page(&base, 2));
    session.query(CollectionQuery {
        page: 2,
        price_floor: 5,
        show_ducats: true,
        ..base
    });
    assert_eq!(
        session.collection().query.page,
        2,
        "the price floor and the ducat toggle filter nothing"
    );
}

#[test]
fn the_page_is_clamped_when_the_matches_shrink() {
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_saved_rows(numbered(150));
    fake.set_game_read(InventoryRead::from(numbered(60)));
    let mut session = Session::start(fake);
    session.query(CollectionQuery {
        page: 4,
        ..CollectionQuery::default()
    });
    assert_eq!(session.collection().rows.len(), 6);

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );

    let slice = session.collection();
    assert_eq!((slice.matching, slice.page_count), (60, 2));
    assert_eq!(slice.query.page, 2, "the page followed the data");
    assert_eq!(slice.rows.len(), 12);
}

#[test]
fn a_query_that_changes_nothing_publishes_nothing() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(numbered(10)));
    let before = session.snapshot().epoch(SliceId::Collection);

    session.query(CollectionQuery::default());

    assert_eq!(session.snapshot().epoch(SliceId::Collection), before);
}

#[test]
fn done_is_never_seen_before_the_page_it_implies() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(numbered(10)));
    let id = session.dispatch(CollectionIntent::SetQuery(CollectionQuery {
        search: "0007".into(),
        ..CollectionQuery::default()
    }));

    assert_eq!(session.finish(id), Outcome::Done);

    assert_eq!(ids(&session.collection().rows), ["/item/0007"]);
}

// ---- filters ---------------------------------------------------------------------

fn varied() -> Vec<CollectionRow> {
    vec![
        CollectionRow {
            platinum: None,
            mastered: true,
            ..row("/frame", "Excalibur", Category::Frame, 1)
        },
        row("/missing", "Zhuge", Category::Weapon, 0),
        row("/mod", "Serration", Category::Mod, 4),
        row("/part", "Paris Prime String", Category::PrimePart, 2),
        ranked("/mod#10", "Serration", 1, 10),
    ]
}

fn priced_session(mode: AccessMode) -> Session {
    let table = table(
        r#"{"Serration": [{"order_type":"sell","median":6.0,"mod_rank":0,"volume":50},
                          {"order_type":"sell","median":48.0,"mod_rank":10,"volume":50}],
            "Paris Prime String": [{"order_type":"sell","median":9.0,"volume":20}]}"#,
    );
    let fake = FakeBackend::new()
        .with_setup(setup(mode))
        .with_saved_read(saved(varied()))
        .with_cached_prices(table)
        .with_clock(NOW);
    let session = Session::start(fake);
    wait_until("prices", || session.collection().totals.priced == 3);
    session
}

#[test]
fn search_and_category_narrow_the_matches() {
    let mut session = priced_session(AccessMode::Full);

    session.query(CollectionQuery {
        search: "  PRIME ".into(),
        ..CollectionQuery::default()
    });
    assert_eq!(ids(&session.collection().rows), ["/part"]);

    session.query(CollectionQuery {
        category: Some(Category::Mod),
        ..CollectionQuery::default()
    });
    assert_eq!(ids(&session.collection().rows), ["/mod", "/mod#10"]);
}

#[test]
fn the_ownership_filters_apply_in_a_mode_that_reads_the_inventory() {
    let mut session = priced_session(AccessMode::Full);
    let by = |ownership| CollectionQuery {
        ownership,
        ..CollectionQuery::default()
    };
    assert!(session.collection().ownership_verified);

    session.query(by(Ownership::Owned));
    assert_eq!(
        ids(&session.collection().rows),
        ["/frame", "/part", "/mod", "/mod#10"]
    );
    session.query(by(Ownership::Mastered));
    assert_eq!(ids(&session.collection().rows), ["/frame"]);
    session.query(by(Ownership::Missing));
    assert_eq!(ids(&session.collection().rows), ["/missing"]);
    session.query(by(Ownership::Tradeable));
    assert_eq!(
        ids(&session.collection().rows),
        ["/part", "/mod", "/mod#10"]
    );
}

#[test]
fn cross_rank_duplicates_keep_individual_rank_quotes_and_sort_descending() {
    let mut session = priced_session(AccessMode::Full);
    session.query(CollectionQuery {
        search: "serration".into(),
        category: Some(Category::Mod),
        ownership: Ownership::Owned,
        spare_only: true,
        sort: Sort::PlatinumDesc,
        ..Default::default()
    });
    let slice = session.collection();
    assert_eq!(ids(&slice.rows), ["/mod#10", "/mod"]);
    assert_eq!(
        slice
            .rows
            .iter()
            .map(|row| row.platinum)
            .collect::<Vec<_>>(),
        [Some(48), Some(6)]
    );
    assert_eq!(slice.rows[0].rank, Some(10));
}

#[test]
fn a_saved_snapshot_cannot_vouch_for_ownership_so_those_filters_do_not_apply() {
    let mut session = priced_session(AccessMode::Companion);
    assert!(!session.collection().ownership_verified);

    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        spare_only: true,
        ..CollectionQuery::default()
    });

    let slice = session.collection();
    assert_eq!(slice.matching, 5, "a hidden control stops filtering");
    assert_eq!(
        slice.query.ownership,
        Ownership::All,
        "the reported query reflects the effective filter"
    );
}

#[test]
fn a_downgrade_stops_the_ownership_filters_in_the_publish_that_reports_it() {
    let mut session = priced_session(AccessMode::Full);
    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        ..CollectionQuery::default()
    });
    assert_eq!(ids(&session.collection().rows), ["/missing"]);

    session.set_mode(AccessMode::Companion);

    let slice = session.collection();
    assert_eq!(slice.matching, 5);
    assert!(!slice.ownership_verified);
}

#[test]
fn spare_takes_two_or_more_copies() {
    let mut session = priced_session(AccessMode::Full);

    session.query(CollectionQuery {
        spare_only: true,
        ..CollectionQuery::default()
    });

    assert_eq!(
        ids(&session.collection().rows),
        ["/part", "/mod", "/mod#10"]
    );
}

#[test]
fn unranked_only_and_the_minimum_price_combine() {
    let mut session = priced_session(AccessMode::Full);

    session.query(CollectionQuery {
        unranked_only: true,
        ..CollectionQuery::default()
    });
    assert_eq!(
        ids(&session.collection().rows),
        ["/mod"],
        "the unranked stack of a mod; the rank-10 row and the part are not"
    );

    session.query(CollectionQuery {
        min_price: 5,
        ..CollectionQuery::default()
    });
    assert_eq!(
        ids(&session.collection().rows),
        ["/part", "/mod", "/mod#10"],
        "6p, 9p and 48p clear 5; nothing unpriced does"
    );

    session.query(CollectionQuery {
        min_price: 10,
        ..CollectionQuery::default()
    });
    assert_eq!(ids(&session.collection().rows), ["/mod#10"]);
}

#[test]
fn unequipped_needs_a_read_that_counted_installed_copies() {
    let counted = vec![
        CollectionRow {
            equipped: Some(1),
            ..row("/a", "Alpha", Category::Mod, 3)
        },
        CollectionRow {
            equipped: Some(1),
            ..row("/b", "Beta", Category::Mod, 1)
        },
    ];
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_rows(counted),
    );
    let unequipped = CollectionQuery {
        unequipped_only: true,
        ..CollectionQuery::default()
    };
    assert!(session.collection().has_equip_data);

    session.query(unequipped.clone());
    assert_eq!(ids(&session.collection().rows), ["/a"]);

    let mut bare = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_rows(vec![row("/a", "Alpha", Category::Mod, 3)]),
    );
    assert!(!bare.collection().has_equip_data);
    bare.query(unequipped);
    assert_eq!(
        bare.collection().matching,
        1,
        "without counts the toggle does not apply, so nothing is hidden by a guess"
    );
}

// ---- sorts and the ducat layer ----------------------------------------------------

#[test]
fn each_sort_orders_the_page_and_ties_fall_back_to_name_then_id() {
    let mut session = priced_session(AccessMode::Full);
    let sorted = |session: &mut Session, sort| {
        session.query(CollectionQuery {
            sort,
            show_ducats: true,
            ..CollectionQuery::default()
        });
        session
            .collection()
            .rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    };

    assert_eq!(
        sorted(&mut session, Sort::NameAsc),
        ["/frame", "/part", "/mod", "/mod#10", "/missing"]
    );
    assert_eq!(
        sorted(&mut session, Sort::QuantityDesc),
        ["/mod", "/part", "/frame", "/mod#10", "/missing"]
    );
    assert_eq!(
        sorted(&mut session, Sort::CategoryAsc),
        ["/frame", "/mod", "/mod#10", "/part", "/missing"]
    );
    assert_eq!(
        sorted(&mut session, Sort::MasteryAsc),
        ["/missing", "/frame", "/part", "/mod", "/mod#10"],
        "unmastered equipment, mastered equipment, then everything that earns no mastery"
    );
    assert_eq!(
        sorted(&mut session, Sort::PlatinumDesc),
        ["/mod#10", "/part", "/mod", "/frame", "/missing"]
    );
}

#[test]
fn hiding_ducats_retires_the_ducat_sort() {
    let mut session = priced_session(AccessMode::Full);

    session.query(CollectionQuery {
        sort: Sort::DucatsDesc,
        show_ducats: false,
        ..CollectionQuery::default()
    });
    assert_eq!(session.collection().query.sort, Sort::PlatinumDesc);
    assert!(!session.collection().query.show_ducats);

    session.query(CollectionQuery {
        sort: Sort::DucatsDesc,
        show_ducats: true,
        ..CollectionQuery::default()
    });
    assert_eq!(session.collection().query.sort, Sort::DucatsDesc);
}

#[test]
fn totals_cover_every_row_whatever_the_filters_and_follow_the_price_floor() {
    let rows = vec![
        CollectionRow {
            platinum: None,
            ..row("/p1", "P1", Category::PrimePart, 2)
        },
        row("/p2", "P2", Category::PrimePart, 3),
        row("/p3", "P3", Category::PrimePart, 0),
    ];
    let table = table(
        r#"{"P1": [{"order_type":"sell","median":4.0,"volume":60}],
            "P2": [{"order_type":"sell","median":5.0,"volume":90}]}"#,
    );
    let mut session = Session::start(
        FakeBackend::new()
            .with_saved_rows(rows)
            .with_cached_prices(table)
            .with_clock(NOW),
    );
    wait_until("prices", || session.collection().totals.priced == 2);
    session.query(CollectionQuery {
        search: "p1".into(),
        ..CollectionQuery::default()
    });

    let totals = session.collection().totals;
    assert_eq!(session.collection().matching, 1);
    assert_eq!(
        (totals.owned, totals.missing, totals.priced, totals.worth),
        (2, 1, 2, 4 * 2 + 5 * 3),
        "a search does not shrink the collection's own bands"
    );

    session.query(CollectionQuery {
        price_floor: 5,
        ..CollectionQuery::default()
    });
    assert_eq!(
        session.collection().totals.sellable_count,
        usize::from(session.collection().totals.sellable > 0),
        "the floor is inclusive and per copy"
    );
}

// ---- collection_ducats ------------------------------------------------------------------------

fn ducat_session(quantity: u32, with_catalog: bool) -> Session {
    let mut fake = FakeBackend::new().with_saved_rows(vec![
        row(
            PARIS_STRING,
            "Paris Prime String",
            Category::PrimePart,
            quantity,
        ),
        row(BRATON, "Braton", Category::Weapon, 1),
    ]);
    if with_catalog {
        fake = fake.with_catalog(catalog(DUCAT_CATALOG));
    }
    Session::start(fake)
}

#[test]
fn a_prime_part_carries_its_ducats_and_plain_equipment_holds_none() {
    let session = ducat_session(3, true);
    let slice = session.collection();

    assert_eq!(
        by_id(&slice.rows, PARIS_STRING).ducats,
        Some(15),
        "joined by catalog path, as enrichment already joins names and artwork"
    );
    assert_eq!(by_id(&slice.rows, BRATON).ducats, None);
    assert_eq!(slice.totals.ducats_at_stake, 45);
}

#[test]
fn a_prime_part_the_player_does_not_own_still_carries_its_ducats() {
    let session = ducat_session(0, true);
    let slice = session.collection();

    let missing = by_id(&slice.rows, PARIS_STRING);
    assert_eq!(missing.platinum, None, "unowned, so unsellable");
    assert_eq!(missing.ducats, Some(15), "but Baro's price for it stands");
    assert_eq!(slice.totals.ducats_at_stake, 0, "and it is not at stake");
}

#[test]
fn a_collection_before_the_catalog_loads_has_no_ducats() {
    let session = ducat_session(3, false);

    assert_eq!(by_id(&session.collection().rows, PARIS_STRING).ducats, None);
}

#[test]
fn a_catalogue_that_arrives_later_adds_the_ducats_without_touching_the_snapshot() {
    let meta = SnapshotMeta::fake("synced").unwrap();
    let fake = all_item_data_fake()
        .with_saved_read(saved(vec![row(
            PARIS_STRING,
            "Paris Prime String",
            Category::PrimePart,
            3,
        )]))
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR);
    let session = Session::start(fake);

    wait_until("the catalogue", || {
        by_id(&session.collection().rows, PARIS_STRING).ducats == Some(15)
    });

    assert_eq!(session.collection().snapshot.as_ref(), Some(&meta));
    assert_eq!(
        session.collection().item_catalog_fetched_unix,
        Some(NOW - HOUR)
    );
    assert!(!session.collection().snapshot_live);
}

// ---- vertical_slice: artwork and enrichment ---------------------------------------------------

#[test]
fn canonical_artwork_reaches_the_collection_slice() {
    let entry = InventoryEntry::new(
        CatalogItem::new(ItemId::new("braton").unwrap(), "Braton", Category::Weapon)
            .unwrap()
            .with_image_name("Braton.png")
            .unwrap(),
        1,
    );
    let session =
        Session::start(FakeBackend::new().with_saved_rows(vec![CollectionRow::from(&entry)]));

    assert_eq!(
        session.collection().rows[0].image_url().as_deref(),
        Some("https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/Braton.png")
    );
}

#[test]
fn a_catalogue_supplies_artwork_the_entry_lacks() {
    let session = Session::start(
        FakeBackend::new()
            .with_saved_rows(vec![row(BRATON, "Braton", Category::Weapon, 1)])
            .with_catalog(catalog(DUCAT_CATALOG)),
    );

    assert_eq!(
        session.collection().rows[0].image_name.as_deref(),
        Some("Braton.png")
    );
}

#[test]
fn a_cached_snapshot_can_be_enriched_without_becoming_fresh() {
    let meta = SnapshotMeta::new(
        SnapshotInstant::parse_rfc_3339("2026-07-25T08:09:10Z").unwrap(),
        "build-42".into(),
        "warframe-memory".into(),
    )
    .unwrap();
    let catalog = catalog(
        br#"[{"uniqueName":"/Lotus/Types/Items/MiscItems/Alertium","name":"Nitain Extract","type":"Misc","category":"Misc","imageName":"Alertium.png"}]"#,
    );
    let mut saved_row = row(ALERTIUM, "Alertium", Category::Resource, 7);
    saved_row.mastered = true;
    let session = Session::start(
        FakeBackend::new()
            .with_saved_read(InventoryRead {
                meta: Some(meta),
                ..InventoryRead::from(vec![saved_row])
            })
            .with_catalog(catalog),
    );

    let slice = session.collection();

    let item = &slice.rows[0];
    assert_eq!(item.name, "Nitain Extract");
    assert_eq!(item.quantity, 7);
    assert!(item.mastered, "the copies are not rewritten");
    assert!(item.image_url().unwrap().ends_with("/Alertium.png"));
    assert_eq!(
        slice.snapshot.as_ref().unwrap().observed_at(),
        SnapshotInstant::from_unix_seconds(1_784_966_950).unwrap()
    );
}

#[test]
fn a_ranked_row_is_described_through_its_catalogue_path() {
    let serration = "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod";
    let catalog = catalog(
        br#"[{"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","imageName":"Serration.png"}]"#,
    );
    let session = Session::start(
        FakeBackend::new()
            .with_saved_rows(vec![ranked(
                &format!("{serration}#10"),
                "Unknown mod",
                1,
                10,
            )])
            .with_catalog(catalog),
    );

    let item = &session.collection().rows[0];

    assert_eq!(item.name, "Serration");
    assert_eq!(item.image_name.as_deref(), Some("Serration.png"));
    assert_eq!(item.rank, Some(10), "enrichment keeps the rank");
}

// ---- collection_pricing -----------------------------------------------------------------------

fn pricing_session(rows: Vec<CollectionRow>, table: PriceTable) -> Session {
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_saved_rows(rows)
        .with_cached_prices(table)
        .with_clock(NOW);
    let session = Session::start(fake);
    wait_until("the price table", || {
        session.health().prices.state != HealthState::Idle
    });
    session
}

fn price_rows(session: &mut Session, row_ids: &[&str]) -> Outcome {
    session.run(CollectionIntent::RefreshPrices {
        row_ids: row_ids.iter().map(|id| (*id).to_owned()).collect(),
    })
}

#[test]
fn a_priced_item_carries_its_platinum_into_the_slice() {
    let session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row(
                "/b",
                "Mirage Prime Systems Blueprint",
                Category::PrimePart,
                3,
            ),
        ],
        table(DUMP),
    );

    let slice = session.collection();

    assert_eq!(by_id(&slice.rows, "/a").platinum, Some(50));
    assert_eq!(by_id(&slice.rows, "/b").platinum, Some(20));
    assert_eq!(slice.totals.worth, 50 + 20 * 3);
}

#[test]
fn an_item_the_dump_does_not_list_has_no_price() {
    let session = pricing_session(
        vec![row("/a", "Bottomless Pit", Category::Resource, 1)],
        table(DUMP),
    );

    assert_eq!(session.collection().rows[0].platinum, None);
}

#[test]
fn a_collection_before_any_prices_load_is_unpriced_rather_than_broken() {
    let session = Session::start(FakeBackend::new().with_saved_rows(vec![row(
        "/a",
        "Serration",
        Category::Resource,
        1,
    )]));

    let item = session.collection().rows[0].clone();

    assert_eq!(
        (item.platinum, item.live, item.priceable),
        (None, false, false)
    );
}

#[test]
fn a_live_price_takes_precedence_over_the_dump_and_says_so() {
    let mut session = pricing_session(
        vec![row("/a", "Serration", Category::Resource, 1)],
        table(DUMP),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(44));

    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    let item = session.collection().rows[0].clone();
    assert_eq!(item.platinum, Some(44));
    assert!(item.live);
}

#[test]
fn a_live_price_answers_for_the_unranked_row_only() {
    let dump = r#"{"Serration": [
        {"order_type":"sell","median":48.0,"mod_rank":10,"volume":40},
        {"order_type":"sell","median":3.0,"mod_rank":0,"volume":300}
    ]}"#;
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Mod, 3),
            ranked("/a#10", "Serration", 1, 10),
        ],
        table(dump),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(4));

    assert_eq!(price_rows(&mut session, &["/a", "/a#10"]), Outcome::Done);

    let slice = session.collection();
    let rows: Vec<_> = slice
        .rows
        .iter()
        .map(|row| (row.rank, row.platinum, row.live))
        .collect();
    assert_eq!(
        rows,
        [(None, Some(4), true), (Some(10), Some(48), false)],
        "the unranked row takes the live 4p, the maxed row the dump's maxed median"
    );
    assert_eq!(
        session.fake.lookups(),
        ["Serration"],
        "one request, not two"
    );
}

#[test]
fn a_ranked_row_is_not_offered_for_a_live_lookup() {
    let mut session = pricing_session(vec![ranked("/a#10", "Serration", 1, 10)], table(DUMP));

    assert_eq!(price_rows(&mut session, &["/a#10"]), Outcome::Done);

    assert!(session.fake.lookups().is_empty());
}

#[test]
fn a_live_price_is_found_through_the_market_name() {
    let dump = r#"{"Axi A1 Relic": [{"order_type":"sell","median":20.0,"volume":30}]}"#;
    let mut session = pricing_session(
        vec![row("/a", "Axi A1 Radiant", Category::Relic, 2)],
        table(dump),
    );
    session
        .fake
        .script_price("Axi A1 Relic (Radiant)", PriceLookup::Priced(31));

    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    let item = session.collection().rows[0].clone();
    assert_eq!(item.platinum, Some(31));
    assert!(item.live);
    assert_eq!(item.market_name.as_deref(), Some("Axi A1 Relic (Radiant)"));
}

#[test]
fn an_item_with_no_live_price_falls_back_to_the_dump_unmarked() {
    let mut session = pricing_session(
        vec![row("/a", "Serration", Category::Resource, 1)],
        table(DUMP),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::Unavailable);

    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    let item = session.collection().rows[0].clone();
    assert_eq!((item.platinum, item.live), (Some(50), false));
}

#[test]
fn a_swept_relic_price_stays_marked_live_after_a_restart() {
    let dump = r#"{"Axi A1 Relic": [{"order_type":"sell","median":25.0,"volume":30}]}"#;
    let mut cached = table(dump);
    cached.insert_checked("Axi A1 Relic", 17);
    let session = pricing_session(
        vec![row("/a", "Axi A1 Radiant", Category::Relic, 2)],
        cached,
    );

    let item = session.collection().rows[0].clone();

    assert_eq!(item.platinum, Some(17));
    assert!(item.live);
}

#[test]
fn a_persisted_checked_price_reads_as_live_for_a_non_relic() {
    let mut cached = table(DUMP);
    cached.insert_checked("Serration", 42);
    let session = pricing_session(vec![row("/a", "Serration", Category::Resource, 1)], cached);

    let item = session.collection().rows[0].clone();

    assert_eq!(
        item.platinum,
        Some(42),
        "the checked price, not the dump's 50"
    );
    assert!(item.live);
}

#[test]
fn only_the_named_items_are_asked_about() {
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row(
                "/b",
                "Mirage Prime Systems Blueprint",
                Category::PrimePart,
                3,
            ),
        ],
        table(DUMP),
    );
    session
        .fake
        .script_price("Mirage Prime Systems Blueprint", PriceLookup::Priced(21));

    assert_eq!(price_rows(&mut session, &["/b"]), Outcome::Done);

    assert_eq!(session.fake.lookups(), ["Mirage Prime Systems Blueprint"]);
}

#[test]
fn one_relic_tier_asked_for_twice_collapses_to_a_single_request() {
    let dump = r#"{
        "Axi A1 Relic": [{"order_type":"sell","median":20.0,"volume":30}],
        "Meso B2 Relic": [{"order_type":"sell","median":15.0,"volume":25}]
    }"#;
    let mut session = pricing_session(
        vec![
            row("/a", "Axi A1 Intact", Category::Relic, 2),
            row("/b", "Meso B2 Radiant", Category::Relic, 1),
            row("/c", "Axi A1 Intact", Category::Relic, 4),
        ],
        table(dump),
    );
    session
        .fake
        .script_price("Axi A1 Relic", PriceLookup::Priced(22));
    session
        .fake
        .script_price("Meso B2 Relic (Radiant)", PriceLookup::Priced(30));

    assert_eq!(price_rows(&mut session, &["/a", "/b", "/c"]), Outcome::Done);

    assert_eq!(
        session.fake.lookups(),
        ["Axi A1 Relic", "Meso B2 Relic (Radiant)"]
    );
}

#[test]
fn an_unresolvable_item_is_not_requested() {
    let mut session = pricing_session(
        vec![row("/a", "Bottomless Pit", Category::Resource, 1)],
        table(DUMP),
    );

    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    assert!(session.fake.lookups().is_empty());
}

#[test]
fn an_item_the_player_does_not_own_is_not_priced() {
    let mut unowned = row("/a", "Serration", Category::Resource, 0);
    unowned.mastered = true;
    let session = pricing_session(
        vec![
            unowned,
            row(
                "/b",
                "Mirage Prime Systems Blueprint",
                Category::PrimePart,
                2,
            ),
        ],
        table(DUMP),
    );

    let slice = session.collection();

    assert_eq!(
        by_id(&slice.rows, "/a").platinum,
        None,
        "quantity 0 is not owned"
    );
    assert_eq!(by_id(&slice.rows, "/b").platinum, Some(20));
    assert_eq!(slice.totals.worth, 40);
}

#[test]
fn only_items_the_backend_can_ask_about_are_offered_for_pricing() {
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row("/b", "Bottomless Pit", Category::Resource, 1),
            row("/c", "Axi A1 Radiant", Category::Relic, 3),
            row("/d", "Serration", Category::Resource, 0),
        ],
        table(
            r#"{
                "Serration": [{"order_type":"sell","median":50.0,"volume":12}],
                "Axi A1 Relic": [{"order_type":"sell","median":20.0,"volume":30}]
            }"#,
        ),
    );
    let slice = session.collection();
    assert!(by_id(&slice.rows, "/a").priceable, "owned and listed");
    assert!(
        !by_id(&slice.rows, "/b").priceable,
        "owned, but no rule reaches a listing"
    );
    let relic = by_id(&slice.rows, "/c");
    assert!(
        relic.priceable && relic.platinum.is_none(),
        "an unswept relic is priceable and unpriced"
    );
    assert!(
        !by_id(&slice.rows, "/d").priceable,
        "quantity 0 is not owned"
    );

    let offered: Vec<&str> = slice
        .rows
        .iter()
        .filter(|row| row.priceable)
        .map(|row| row.id.as_str())
        .collect();
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(51));
    session
        .fake
        .script_price("Axi A1 Relic (Radiant)", PriceLookup::Priced(25));
    assert_eq!(price_rows(&mut session, &offered), Outcome::Done);
    assert_eq!(
        session.fake.lookups().len(),
        offered.len(),
        "the count the control shows and the work the backend does are the same set"
    );
}

#[test]
fn a_live_pricing_pass_reports_its_own_progress() {
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row(
                "/b",
                "Mirage Prime Systems Blueprint",
                Category::PrimePart,
                3,
            ),
        ],
        table(DUMP),
    );
    assert_eq!(
        session.collection().pricing,
        None,
        "no pass is not a pass at zero"
    );
    let fake = Arc::clone(&session.fake);
    fake.script_price("Mirage Prime Systems Blueprint", PriceLookup::Priced(21));
    fake.script_price("Serration", PriceLookup::Priced(44));
    fake.hold_lookup(Some("Serration"));

    let id = session.dispatch(CollectionIntent::RefreshPrices {
        row_ids: vec!["/a".into(), "/b".into()],
    });

    wait_until("half the pass", || {
        session.collection().pricing
            == Some(runtime::collection::PricingProgress { done: 1, total: 2 })
    });
    assert_eq!(
        by_id(&session.collection().rows, "/b").platinum,
        Some(21),
        "a price shows as soon as it lands"
    );
    fake.hold_lookup(None);
    assert_eq!(session.finish(id), Outcome::Done);
    session.settle();
    assert_eq!(
        session.collection().pricing,
        None,
        "the readout clears, or the control stays disabled forever"
    );
}

#[test]
fn a_cancelled_pass_keeps_what_it_already_priced() {
    let mut session = pricing_session(
        vec![
            row("/a", "Alpha Prime Part", Category::PrimePart, 1),
            row("/b", "Beta Prime Part", Category::PrimePart, 1),
            row("/c", "Gamma Prime Part", Category::PrimePart, 1),
        ],
        table(
            r#"{"Alpha Prime Part": [{"order_type":"sell","median":1.0,"volume":9}],
                "Beta Prime Part": [{"order_type":"sell","median":2.0,"volume":9}],
                "Gamma Prime Part": [{"order_type":"sell","median":3.0,"volume":9}]}"#,
        ),
    );
    let fake = Arc::clone(&session.fake);
    fake.script_price("Alpha Prime Part", PriceLookup::Priced(11));
    fake.script_price("Beta Prime Part", PriceLookup::Priced(12));
    fake.script_price("Gamma Prime Part", PriceLookup::Priced(13));
    fake.hold_lookup(Some("Beta Prime Part"));
    let pass = session.dispatch(CollectionIntent::RefreshPrices {
        row_ids: vec!["/a".into(), "/b".into(), "/c".into()],
    });
    wait_until("the second lookup", || fake.lookups().len() == 2);

    assert_eq!(session.run(CollectionIntent::CancelPrices), Outcome::Done);
    fake.hold_lookup(None);

    assert_eq!(
        session.finish(pass),
        Outcome::Failed(IntentError::Cancelled)
    );
    session.settle();
    let slice = session.collection();
    assert_eq!(
        fake.lookups(),
        ["Alpha Prime Part", "Beta Prime Part"],
        "the third name was never asked"
    );
    assert_eq!(by_id(&slice.rows, "/a").platinum, Some(11));
    assert!(by_id(&slice.rows, "/a").live);
    assert_eq!(
        by_id(&slice.rows, "/b").platinum,
        Some(12),
        "the lookup in flight when the pass was stopped is still an answer"
    );
    assert_eq!(by_id(&slice.rows, "/c").platinum, Some(3));
    assert_eq!(slice.pricing, None);
    let saved = fake.saved_prices().expect("what it priced is saved");
    assert!(saved.has_checked_price("Alpha Prime Part"));
}

#[test]
fn a_request_while_a_pass_runs_joins_it() {
    let mut session = pricing_session(
        vec![
            row("/a", "Alpha Prime Part", Category::PrimePart, 1),
            row("/b", "Beta Prime Part", Category::PrimePart, 1),
            row("/c", "Gamma Prime Part", Category::PrimePart, 1),
        ],
        table(
            r#"{"Alpha Prime Part": [{"order_type":"sell","median":1.0,"volume":9}],
                "Beta Prime Part": [{"order_type":"sell","median":2.0,"volume":9}],
                "Gamma Prime Part": [{"order_type":"sell","median":3.0,"volume":9}]}"#,
        ),
    );
    let fake = Arc::clone(&session.fake);
    for name in ["Alpha Prime Part", "Beta Prime Part", "Gamma Prime Part"] {
        fake.script_price(name, PriceLookup::Priced(9));
    }
    fake.hold_lookup(Some("Alpha Prime Part"));
    let first = session.dispatch(CollectionIntent::RefreshPrices {
        row_ids: vec!["/a".into(), "/b".into()],
    });
    wait_until("the first lookup", || fake.lookups().len() == 1);

    let second = session.dispatch(CollectionIntent::RefreshPrices {
        row_ids: vec!["/b".into(), "/c".into()],
    });
    wait_until("the joined total", || {
        session.collection().pricing.is_some_and(|p| p.total == 3)
    });
    fake.hold_lookup(None);

    assert_eq!(session.finish(first), Outcome::Done);
    assert_eq!(session.finish(second), Outcome::Done);
    assert_eq!(
        fake.lookups().len(),
        3,
        "one request per name across both asks"
    );
    assert_eq!(fake.price_saves(), 1, "one save for the whole pass");
}

#[test]
fn an_answer_of_nobody_selling_is_recorded_and_an_unreachable_market_is_not() {
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row(
                "/b",
                "Mirage Prime Systems Blueprint",
                Category::PrimePart,
                1,
            ),
        ],
        table(DUMP),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::NoSellers);
    session
        .fake
        .script_price("Mirage Prime Systems Blueprint", PriceLookup::Unavailable);

    assert_eq!(price_rows(&mut session, &["/a", "/b"]), Outcome::Done);

    let saved = session.fake.saved_prices().expect("saved");
    assert!(saved.has_been_checked("Serration"));
    assert!(!saved.has_been_checked("Mirage Prime Systems Blueprint"));
    let prices = session.health().prices.clone();
    assert_eq!(prices.state, HealthState::Degraded);
    assert!(
        prices.message.contains("could not be reached") || prices.message.contains("only some")
    );
}

#[test]
fn a_pass_whose_prices_cannot_be_saved_says_so() {
    let mut session = pricing_session(
        vec![row("/a", "Serration", Category::Resource, 1)],
        table(DUMP),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(44));
    session.fake.fail_price_saves(true);

    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    let prices = session.health().prices.clone();
    assert_eq!(prices.state, HealthState::Degraded);
    assert!(prices.message.contains("could not be saved"));
    assert_eq!(
        session.collection().rows[0].platinum,
        Some(44),
        "the price is still shown"
    );
}

#[test]
fn pricing_needs_a_backend_with_a_market_source() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(vec![row(
        "/a",
        "Serration",
        Category::Resource,
        1,
    )]));

    let outcome = price_rows(&mut session, &["/a"]);

    assert!(matches!(
        outcome,
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(_)))
    ));
}

// ---- the item data refresh policy -------------------------------------------------------------

#[test]
fn fresh_caches_are_read_and_not_refetched() {
    let fake = all_item_data_fake()
        .with_saved_read(saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]))
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - 2 * HOUR)
        .with_cached_prices(current_table(DUMP));
    let mut session = Session::start(fake);

    session.wait_for_item_data([0, 0, 0]);
    session.quiesce();

    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(session.fake.fetch_count(kind), 0, "{kind:?}");
    }
    let health = session.health();
    assert_eq!(health.catalog.state, HealthState::Ready);
    assert_eq!(health.catalog.last_success, Some(NOW - HOUR));
    assert_eq!(
        session.collection().item_catalog_source,
        Some(runtime::collection::Via::Cache)
    );
    assert_eq!(health.prices.state, HealthState::Ready);
    let freshness = session.collection();
    assert_eq!(freshness.catalog_freshness.success_unix, Some(NOW - HOUR));
    assert_eq!(freshness.relic_freshness.success_unix, Some(NOW - 2 * HOUR));
    assert_eq!(freshness.prices_freshness.success_unix, Some(NOW));
    assert_eq!(freshness.catalog_freshness.attempt_unix, None);
    assert_eq!(freshness.relic_freshness.attempt_unix, None);
    assert_eq!(freshness.prices_freshness.attempt_unix, None);
    assert_eq!(
        session.collection().rows[0].image_name.as_deref(),
        Some("Braton.png")
    );
}

#[test]
fn relic_cache_refreshes_only_after_24_hours() {
    for (age, expected_fetches) in [(6 * HOUR, 0), (DAY, 0), (DAY + 1, 1)] {
        let fake = all_item_data_fake()
            .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
            .with_cached_relic_catalog(relic_index(), NOW - age)
            .with_cached_prices(current_table(DUMP));
        fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
        let mut session = Session::start(fake);
        session.wait_for_item_data([0, expected_fetches, 0]);
        session.quiesce();
        assert_eq!(
            session.fake.fetch_count(ItemKind::Relics),
            expected_fetches,
            "age {age}"
        );
    }
}

#[test]
fn a_stale_cache_is_used_at_once_and_refetched_exactly_once() {
    let fake = all_item_data_fake()
        .with_saved_read(saved(vec![row(
            PARIS_STRING,
            "Paris Prime String",
            Category::PrimePart,
            3,
        )]))
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - 8 * DAY)
        .with_cached_relic_catalog(relic_index(), NOW - 31 * DAY)
        .with_cached_prices(
            PriceTable::from_dump_json(DUMP.as_bytes(), &civil_date(NOW - 2 * DAY)).unwrap(),
        );
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    let mut session = Session::start(fake);

    session.wait_for_item_data([1, 1, 1]);
    session.quiesce();

    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(session.fake.fetch_count(kind), 1, "{kind:?}");
    }
    let health = session.health();
    assert_eq!(health.catalog.state, HealthState::Ready);
    assert_eq!(health.catalog.message, "Current public item catalog loaded");
    assert_eq!(health.catalog.last_success, Some(NOW));
    assert_eq!(
        session.collection().item_catalog_source,
        Some(runtime::collection::Via::Network)
    );
    assert_eq!(health.prices.state, HealthState::Ready);
    assert!(health.prices.message.contains(&civil_date(NOW)));
    assert_eq!(session.fake.price_saves(), 1, "the new dump is saved");
    let slice = session.collection();
    assert_eq!(slice.relic_catalog.as_ref().unwrap().fetched_unix, NOW);
    for status in [
        &slice.catalog_freshness,
        &slice.relic_freshness,
        &slice.prices_freshness,
    ] {
        assert_eq!(status.attempt_unix, Some(NOW));
        assert_eq!(status.success_unix, Some(NOW));
        assert!(status.available && status.refreshed && !status.failed);
    }
    assert_eq!(
        slice.prices_freshness.coverage.as_deref(),
        Some(civil_date(NOW).as_str())
    );
    assert_eq!(by_id(&slice.rows, PARIS_STRING).ducats, Some(15));
}

#[test]
fn a_missing_cache_is_fetched_once_per_kind() {
    let fake = all_item_data_fake();
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    let mut session = Session::start(fake.with_item_data());

    session.wait_for_item_data([1, 1, 1]);
    session.quiesce();

    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(session.fake.fetch_count(kind), 1, "{kind:?}");
    }
}

#[test]
fn automatic_price_refresh_uses_fetch_age_and_preserves_coverage() {
    let coverage = civil_date(NOW - 2 * DAY);
    for (stamp, expect_refresh) in [
        (Some(NOW - 7 * 60), false),
        (Some(NOW - 6 * HOUR + 1), false),
        (Some(NOW - 6 * HOUR), true),
        (Some(NOW - DAY), true),
        (None, true),
    ] {
        let mut prices = PriceTable::from_dump_json(DUMP.as_bytes(), &coverage).unwrap();
        if let Some(stamp) = stamp {
            prices.set_fetched_unix(stamp);
        }
        let fake = all_item_data_fake().with_cached_prices(prices);
        fake.script_price_dump(Ok(current_table(DUMP)));
        let mut session = Session::start(fake);
        if expect_refresh {
            wait_until("the refetch", || {
                session.fake.fetch_count(ItemKind::Prices) == 1
                    && session.collection().prices_freshness.success_unix == Some(NOW)
            });
        } else {
            wait_until("cached prices", || {
                session.collection().prices_freshness.available
            });
            session.quiesce();
            assert_eq!(session.fake.fetch_count(ItemKind::Prices), 0);
            let prices = &session.collection().prices_freshness;
            assert_eq!(prices.success_unix, stamp);
            assert_eq!(prices.coverage.as_deref(), Some(coverage.as_str()));
        }
    }
}

#[test]
fn lagging_legacy_prices_attempt_exact_quote_migration_immediately() {
    let mut prices =
        PriceTable::from_dump_json(DUMP.as_bytes(), &civil_date(NOW - 2 * DAY)).unwrap();
    prices.set_fetched_unix(NOW - 7 * 60);
    let mut legacy = serde_json::to_value(prices).unwrap();
    legacy["schema"] = 3.into();
    let legacy: PriceTable = serde_json::from_value(legacy).unwrap();
    assert!(legacy.needs_exact_refresh());
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(legacy);
    fake.set_game_read(saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]));
    fake.script_price_dump(Err(BackendError::Unavailable("history offline".into())));
    let mut session = Session::start(fake);
    wait_until("the migration attempt", || {
        session.collection().prices_freshness.failed
    });
    assert_eq!(session.fake.fetch_count(ItemKind::Prices), 1);

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.quiesce();
    assert_eq!(session.fake.fetch_count(ItemKind::Prices), 1);
}

#[test]
fn failed_automatic_check_backs_off_and_manual_refresh_can_retry() {
    let mut prices =
        PriceTable::from_dump_json(DUMP.as_bytes(), &civil_date(NOW - 2 * DAY)).unwrap();
    prices.set_fetched_unix(NOW - DAY);
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(prices);
    fake.set_game_read(saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]));
    fake.script_price_dump(Err(BackendError::Unavailable("history offline".into())));
    let mut session = Session::start(fake);
    wait_until("the failed price check", || {
        session.collection().prices_freshness.failed
    });

    session.fake.set_clock(NOW + 6 * HOUR - 1);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.quiesce();
    assert_eq!(session.fake.fetch_count(ItemKind::Prices), 1);

    session.fake.set_clock(NOW + 6 * HOUR);
    session
        .fake
        .script_price_dump(Err(BackendError::Unavailable("still offline".into())));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    wait_until("the automatic retry", || {
        session.fake.fetch_count(ItemKind::Prices) == 2
            && session.collection().prices_freshness.failed
            && !session.collection().prices_freshness.refreshing
    });

    session.fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    session
        .fake
        .script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    session.fake.script_price_dump(Ok(current_table(DUMP)));
    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Done
    );
    assert_eq!(session.fake.fetch_count(ItemKind::Prices), 3);
    assert!(!session.collection().prices_freshness.failed);
}

#[test]
fn concurrent_requests_join_the_refresh_already_running() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);
    session.fake.hold_fetches(true);

    let first = session.dispatch(CollectionIntent::RefreshItemData);
    wait_until("the fetches", || {
        [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices]
            .iter()
            .all(|kind| session.fake.fetch_count(*kind) == 1)
    });
    let second = session.dispatch(CollectionIntent::RefreshItemData);
    session.quiesce();
    session.fake.hold_fetches(false);

    assert_eq!(session.finish(first), Outcome::Done);
    assert_eq!(session.finish(second), Outcome::Done);
    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(
            session.fake.fetch_count(kind),
            1,
            "{kind:?}: joined, not repeated"
        );
    }
}

#[test]
fn an_explicit_request_refetches_what_is_fresh() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);

    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Done
    );

    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(session.fake.fetch_count(kind), 1, "{kind:?}");
    }
    assert_eq!(
        session.health().catalog.message,
        "Current public item catalog loaded"
    );
}

#[test]
fn a_request_made_while_the_startup_refresh_runs_joins_it() {
    let fake = all_item_data_fake();
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    fake.hold_fetches(true);
    let mut session = Session::start(fake.with_item_data());
    wait_until("the startup fetches", || {
        [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices]
            .iter()
            .all(|kind| session.fake.fetch_count(*kind) == 1)
    });

    let request = session.dispatch(CollectionIntent::RefreshItemData);
    session.quiesce();
    session.fake.hold_fetches(false);

    assert_eq!(session.finish(request), Outcome::Done);
    for kind in [ItemKind::Catalog, ItemKind::Relics, ItemKind::Prices] {
        assert_eq!(
            session.fake.fetch_count(kind),
            1,
            "{kind:?}: the startup refresh and the request are one fetch"
        );
    }
}

#[test]
fn a_failed_refresh_keeps_the_cached_catalogue_and_reports_a_degraded_catalog() {
    let fake = all_item_data_fake()
        .with_saved_read(saved(vec![row(
            PARIS_STRING,
            "Paris Prime String",
            Category::PrimePart,
            3,
        )]))
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - 8 * DAY)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.script_catalog(Err(BackendError::Catalog(
        "No valid WFCD catalog is available".into(),
    )));
    let mut session = Session::start(fake);
    wait_until("the failed refresh", || {
        session.fake.fetch_count(ItemKind::Catalog) == 1
            && session.health().catalog.message.contains("No valid")
    });

    let health = session.health();
    assert_eq!(health.catalog.state, HealthState::Degraded);
    assert_eq!(health.catalog.last_success, Some(NOW - 8 * DAY));
    assert_eq!(
        by_id(&session.collection().rows, PARIS_STRING).ducats,
        Some(15),
        "the cached catalogue still describes the rows"
    );
    session.query(CollectionQuery {
        catalogue: true,
        checklist_group: Some(ChecklistGroup::Primary),
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 2);
    assert_eq!(
        session.collection().checklist_group_progress[&ChecklistGroup::Primary].unknown,
        2
    );
    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Failed(IntentError::Backend(BackendError::Catalog(
            "No valid WFCD catalog is available".into()
        ))),
        "an explicit request says why"
    );
    assert_eq!(session.health().catalog.state, HealthState::Degraded);
    assert_eq!(session.collection().matching, 2);
    assert_eq!(
        session.collection().checklist_group_progress[&ChecklistGroup::Primary].unknown,
        2
    );
}

#[test]
fn a_failed_refresh_without_a_catalogue_is_a_failed_catalog() {
    let fake = all_item_data_fake();
    fake.script_catalog(Err(BackendError::Catalog(
        "No valid WFCD catalog is available".into(),
    )));
    let session = Session::start(fake.with_item_data());

    wait_until("the failure", || {
        session.health().catalog.state == HealthState::Failed
    });

    assert_eq!(
        session.health().catalog.message,
        "No valid WFCD catalog is available"
    );
    assert_eq!(session.health().catalog.last_success, None);
    assert_eq!(session.collection().item_catalog_source, None);
}

#[test]
fn missing_catalogue_retries_after_failed_startup() {
    let fake = all_item_data_fake()
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.set_game_read(saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]));
    fake.script_catalog(Err(BackendError::Catalog("offline".into())));
    let mut session = Session::start(fake.with_item_data());
    wait_until("startup failure", || {
        session.collection().catalog_freshness.failed
    });
    session.fake.set_clock(NOW + HOUR - 1);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.quiesce();
    assert_eq!(session.fake.fetch_count(ItemKind::Catalog), 1);
    session.fake.set_clock(NOW + HOUR);
    session.fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW + HOUR,
        CatalogLoadSource::Network,
    )));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    wait_until("catalogue retry", || {
        session.fake.fetch_count(ItemKind::Catalog) == 2
            && session.collection().item_catalog_available
    });
}

#[test]
fn a_catalogue_that_fell_back_to_the_stale_cache_reads_degraded() {
    let fake = all_item_data_fake().with_cached_catalog(catalog(DUCAT_CATALOG), NOW - 8 * DAY);
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW - 8 * DAY,
        CatalogLoadSource::StaleCache,
    )));
    let session = Session::start(fake);

    wait_until("the fallback", || {
        session.fake.fetch_count(ItemKind::Catalog) == 1
            && session.collection().catalog_freshness.failed
    });
    let slice = session.collection();
    assert_eq!(session.health().catalog.state, HealthState::Degraded);
    assert_eq!(slice.catalog_freshness.attempt_unix, Some(NOW));
    assert_eq!(slice.catalog_freshness.success_unix, Some(NOW - 8 * DAY));
    assert!(slice.catalog_freshness.available);
}

#[test]
fn a_failed_relic_catalogue_degrades_the_catalog_row_without_losing_the_catalogue() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.script_relic_catalog(Err(BackendError::Catalog("relics are gone".into())));
    let session = Session::start(fake);

    wait_until("the relic failure beside the catalogue", || {
        let message = session.health().catalog.message.clone();
        message.contains("relics are gone") && message.contains("loaded from cache")
    });

    let health = session.health();
    assert_eq!(health.catalog.state, HealthState::Degraded);
    assert!(
        health
            .catalog
            .message
            .contains("Public item catalog loaded from cache")
    );
    assert!(session.collection().relic_catalog.is_none());
}

#[test]
fn a_failed_dump_keeps_the_cached_prices_and_without_a_table_fails() {
    let with_cache = all_item_data_fake().with_cached_prices(table(DUMP));
    with_cache.script_price_dump(Err(BackendError::Unavailable(
        "No warframe.market price dump could be read".into(),
    )));
    let session = Session::start(with_cache);
    wait_until("the failed dump", || {
        session.fake.fetch_count(ItemKind::Prices) == 1
            && session.health().prices.state == HealthState::Degraded
    });
    assert!(session.health().prices.message.contains("price dump"));
    assert_eq!(session.health().prices.last_success, None);
    assert_eq!(
        session.collection().prices_freshness.attempt_unix,
        Some(NOW)
    );
    assert!(
        session.collection().prices_freshness.available
            && session.collection().prices_freshness.failed
    );

    let bare = Session::start(all_item_data_fake().with_item_data());
    wait_until("no table at all", || {
        bare.health().prices.state == HealthState::Failed
    });
}

#[test]
fn fresh_legacy_relic_cache_is_refreshed_without_losing_its_timestamp() {
    let mut read = relic_read(NOW - HOUR, CatalogLoadSource::StaleCache);
    read.requires_refresh = true;
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_read(read)
        .with_cached_prices(current_table(DUMP));
    fake.script_relic_catalog(Err(BackendError::Unavailable("offline".into())));
    let session = Session::start(fake);
    wait_until("legacy relic refresh", || {
        session.fake.fetch_count(ItemKind::Relics) == 1
            && session.collection().relic_freshness.failed
    });
    assert_eq!(
        session.collection().relic_freshness.success_unix,
        Some(NOW - HOUR)
    );
}

#[test]
fn an_inventory_read_refreshes_what_has_gone_stale() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.set_game_read(saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]));
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW + 8 * DAY,
        CatalogLoadSource::Network,
    )));
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);
    session.fake.set_clock(NOW + 8 * DAY);

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );

    wait_until("the catalogue and relic refreshes", || {
        session.fake.fetch_count(ItemKind::Catalog) == 1
            && session.health().catalog.last_success == Some(NOW + 8 * DAY)
            && session.fake.fetch_count(ItemKind::Relics) == 1
    });
    assert_eq!(
        session.fake.fetch_count(ItemKind::Relics),
        1,
        "the relic refresh is due after 24 hours"
    );
}

#[test]
fn a_read_that_brings_a_fresh_catalogue_does_not_trigger_another_fetch() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.set_game_read(InventoryRead {
        catalog: Some(catalog_read(
            DUCAT_CATALOG,
            NOW + 8 * DAY,
            CatalogLoadSource::Network,
        )),
        ..saved(vec![row(BRATON, "Braton", Category::Weapon, 1)])
    });
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);
    session.fake.set_clock(NOW + 8 * DAY);

    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.quiesce();

    assert_eq!(session.fake.fetch_count(ItemKind::Catalog), 0);
}

#[test]
fn a_backend_without_item_data_is_left_alone() {
    let mut session = Session::start(FakeBackend::new().with_saved_rows(vec![row(
        BRATON,
        "Braton",
        Category::Weapon,
        1,
    )]));
    session.quiesce();

    let health = session.health();
    assert_eq!(health.catalog.state, HealthState::Idle);
    assert_eq!(health.prices.state, HealthState::Idle);
    assert!(matches!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(_)))
    ));
}

#[test]
fn queries_and_price_passes_leave_the_mastery_epoch_alone() {
    let mut session = pricing_session(
        vec![
            row("/a", "Serration", Category::Resource, 1),
            row(BRATON, "Braton", Category::Weapon, 1),
        ],
        table(DUMP),
    );
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(44));
    let mastery = session.snapshot().epoch(SliceId::Mastery);
    let collection = session.snapshot().epoch(SliceId::Collection);

    session.query(CollectionQuery {
        search: "ser".into(),
        ..CollectionQuery::default()
    });
    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.epoch(SliceId::Mastery), mastery);
    assert!(snapshot.epoch(SliceId::Collection) > collection);
}

#[test]
fn saved_and_live_mastery_survives_while_checklist_requires_live_evidence() {
    let saved = saved(vec![row(BRATON, "Braton", Category::Weapon, 1)]);
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_saved_read(saved.clone())
        .with_game_rows(saved.rows.clone())
        .with_catalog(catalog(DUCAT_CATALOG));
    let mut session = Session::start(fake);
    session.settle();
    assert!(session.snapshot().slices.mastery.available);
    assert!(!session.collection().live_read);
    assert!(!session.collection().checklist_verified);
    session
        .fake
        .fail_inventory(Some(BackendError::Unavailable("private error".into())));
    assert!(matches!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert_eq!(
        session.collection().inventory,
        runtime::collection::RefreshState::Failed
    );
    assert!(session.snapshot().slices.mastery.available);
    assert!(!session.collection().checklist_verified);
    session.fake.fail_inventory(None);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.snapshot().slices.mastery.available);
    assert!(session.collection().live_read);
    assert_eq!(
        session.run(CollectionIntent::LoadFakeSession),
        Outcome::Done
    );
    assert!(!session.collection().live_read);
    assert!(session.snapshot().slices.mastery.available);
    assert!(!session.collection().checklist_verified);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session
        .fake
        .fail_inventory(Some(BackendError::Unavailable("private error".into())));
    assert!(matches!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert!(
        session.snapshot().slices.mastery.available,
        "a later failure preserves valid evidence"
    );
    session.query(CollectionQuery {
        category: Some(Category::Weapon),
        spare_only: true,
        ownership: Ownership::Owned,
        ..Default::default()
    });
    session.set_mode(AccessMode::Companion);
    let collection = session.collection();
    assert!(!collection.live_read && !collection.query.spare_only);
    assert_eq!(collection.query.ownership, Ownership::All);
    assert_eq!(collection.query.category, Some(Category::Weapon));
    assert!(!session.snapshot().slices.mastery.available);
    session.set_mode(AccessMode::Full);
    assert!(session.snapshot().slices.mastery.available);
    assert!(!session.collection().checklist_verified);
    assert!(!session.collection().query.spare_only);
}

#[test]
fn mastery_requires_a_saved_observation_or_a_successful_read() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_rows(vec![row(BRATON, "Braton", Category::Weapon, 1)])
            .with_game_rows(vec![row(BRATON, "Braton", Category::Weapon, 1)])
            .with_catalog(catalog(DUCAT_CATALOG)),
    );
    session.settle();
    assert!(!session.snapshot().slices.mastery.available);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.snapshot().slices.mastery.available);
    session.set_mode(AccessMode::Companion);
    assert!(!session.snapshot().slices.mastery.available);
    session.set_mode(AccessMode::Full);
    assert!(session.snapshot().slices.mastery.available);
    assert!(!session.collection().checklist_verified);
}

#[test]
fn catalogue_checklist_combines_paths_and_requires_current_evidence() {
    let mod_path = "/Lotus/Upgrades/Mods/Rifle/Test";
    let sold_path = "/Lotus/Powersuits/Fixture/Sold";
    let missing_path = "/Lotus/Weapons/Tenno/Rifle/Missing";
    let resource_path = "/Lotus/Types/Items/MiscItems/Fixture";
    let moa_path = "/Lotus/Types/Friendly/Pets/MoaPets/Fixture";
    let index = catalog(br#"[
        {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/Test","name":"Test mod","category":"Mods","type":"Rifle Mod","imageName":"Test.png"},
        {"uniqueName":"/Lotus/Powersuits/Fixture/Sold","name":"Sold frame","category":"Warframes","type":"Warframe","masterable":true},
        {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Missing","name":"Missing weapon","category":"Primary","type":"Rifle","masterable":true,"imageName":"Missing.png"},
        {"uniqueName":"/Lotus/Types/Items/MiscItems/Fixture","name":"Fixture resource","category":"Resources","type":"Resource"},
        {"uniqueName":"/Lotus/Types/Friendly/Pets/MoaPets/Fixture","name":"Fixture MOA","category":"Companions","type":"Moa","masterable":true},
        {"uniqueName":"/Lotus/Types/Unclassified","name":"Unknown entry","category":"Other","type":"Other"}
    ]"#);
    let holdings = vec![
        ranked(&format!("{mod_path}#0"), "Test mod", 1, 0),
        ranked(&format!("{mod_path}#10"), "Test mod", 1, 10),
        CollectionRow {
            mastered: true,
            ..row(sold_path, "Sold frame", Category::Frame, 0)
        },
    ];
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_saved_read(saved(holdings.clone()))
            .with_game_rows(holdings.clone())
            .with_catalog(index),
    );
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{
        "LastInventorySync":1, "Suits":[],
        "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],
        "RawUpgrades":[], "Upgrades":[], "MiscItems":[],
        "MoaPets":[{"ItemType":"/Lotus/Types/Friendly/Pets/MoaPets/Fixture"}],
        "XPInfo":[{"ItemType":"/Lotus/Powersuits/Fixture/Sold","XP":900000}]
    }"#,
        )
        .unwrap();
    session.fake.set_game_read(InventoryRead {
        rows: holdings,
        facts: Some(facts),
        ..Default::default()
    });
    let base = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    session.query(base.clone());
    let slice = session.collection();
    assert_eq!(slice.total_entries, 6);
    assert!(!slice.checklist_verified);
    let saved_mods = slice
        .checklist_group_progress
        .get(&ChecklistGroup::Mods)
        .unwrap();
    assert_eq!(
        (saved_mods.owned, saved_mods.unowned, saved_mods.unknown),
        (0, 0, 2)
    );
    assert_eq!(saved_mods.mastery_not_applicable, 2);
    assert_eq!(saved_mods.unknown, 2);
    assert_eq!(
        slice.checklist_group_progress[&ChecklistGroup::Primary].unknown,
        1
    );
    assert_eq!(slice.item_catalog_fetched_unix, None);
    assert!(!slice.snapshot_live);
    assert_eq!(
        ids(&slice.rows)
            .iter()
            .filter(|id| id.starts_with(mod_path))
            .count(),
        2
    );
    assert!(!ids(&slice.rows).contains(&mod_path));
    assert!(ids(&slice.rows).contains(&missing_path));
    assert!(ids(&slice.rows).contains(&resource_path));
    assert!(ids(&slice.rows).contains(&moa_path));
    assert!(!ids(&slice.rows).contains(&"/Lotus/Types/Unclassified"));
    assert_eq!(
        by_id(&slice.rows, missing_path).image_name.as_deref(),
        Some("Missing.png")
    );
    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        ..base.clone()
    });
    assert_eq!(session.collection().query.ownership, Ownership::All);
    session.set_mode(AccessMode::Full);
    assert!(!session.collection().checklist_verified);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.collection().checklist_verified);
    let progress = session.collection().checklist_group_progress.clone();
    let mods = progress.get(&ChecklistGroup::Mods).unwrap();
    assert_eq!((mods.owned, mods.unowned, mods.unknown), (2, 0, 0));
    assert_eq!(mods.mastery_not_applicable, 2);
    let frame = progress.get(&ChecklistGroup::Warframes).unwrap();
    assert_eq!(
        (frame.unowned, frame.mastered, frame.mastery_known),
        (1, 1, 1)
    );
    assert!(
        !session.collection().snapshot_live,
        "a live read without a timestamp must not relabel the saved observation"
    );
    session.query(CollectionQuery {
        ownership: Ownership::Owned,
        ..base.clone()
    });
    assert_eq!(session.collection().matching, 2);
    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        ..base.clone()
    });
    assert_eq!(session.collection().matching, 2);
    assert!(ids(&session.collection().rows).contains(&sold_path));
    assert!(ids(&session.collection().rows).contains(&missing_path));
    session.query(CollectionQuery {
        ownership: Ownership::Mastered,
        ..base.clone()
    });
    assert_eq!(ids(&session.collection().rows), [sold_path]);
    session.query(CollectionQuery {
        category: Some(Category::Weapon),
        search: "missing".into(),
        ..base.clone()
    });
    assert_eq!(ids(&session.collection().rows), [missing_path]);
    assert_eq!(
        session.collection().checklist_group_progress[&ChecklistGroup::Mods].owned,
        2
    );
    assert_eq!(session.collection().checklist_counts.mastered, 1);
    assert_eq!(session.collection().checklist_counts.unknown, 2);
    assert!(Arc::ptr_eq(
        &progress,
        &session.collection().checklist_group_progress
    ));
    session.query(CollectionQuery {
        search: "moa".into(),
        ..base.clone()
    });
    assert_eq!(ids(&session.collection().rows), [moa_path]);
    assert_eq!(
        session.collection().rows[0].checklist_ownership,
        runtime::collection::ChecklistOwnership::Unknown
    );
    session.fake.set_game_read(saved(vec![row(
        missing_path,
        "Missing weapon",
        Category::Weapon,
        1,
    )]));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(session.collection().snapshot_live);
    session.query(CollectionQuery {
        ownership: Ownership::Mastered,
        ..base.clone()
    });
    session.set_mode(AccessMode::Companion);
    assert!(!session.collection().checklist_verified);
    assert!(!session.collection().snapshot_live);
    assert_eq!(session.collection().query.ownership, Ownership::All);
    session.set_mode(AccessMode::Full);
    assert!(!session.collection().checklist_verified);
    session.query(CollectionQuery::default());
    assert_eq!(
        session.collection().total_entries,
        1,
        "legacy queries remain holdings-only"
    );
}

#[test]
fn catalogue_checklist_pages_and_resets_without_changing_legacy_queries() {
    let json = format!("[{}]", (0..110).map(|i| format!(r#"{{"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Item{i:03}","name":"Item {i:03}","type":"Rifle","category":"Primary","masterable":true}}"#)).collect::<Vec<_>>().join(","));
    let mut session = Session::start(FakeBackend::new().with_catalog(catalog(json.as_bytes())));
    let query = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    session.query(query.clone());
    assert_eq!(
        (
            session.collection().matching,
            session.collection().page_count
        ),
        (110, 3)
    );
    session.query(CollectionQuery {
        page: 2,
        ..query.clone()
    });
    assert_eq!(session.collection().rows.len(), PAGE_SIZE);
    assert_eq!(session.collection().rows[0].name, "Item 048");
    session.query(CollectionQuery {
        search: "Item 10".into(),
        page: 2,
        ..query
    });
    assert_eq!(session.collection().query.page, 1);
    assert_eq!(session.collection().matching, 10);
    assert_eq!(
        session.collection().checklist_group_progress[&ChecklistGroup::Primary].unknown,
        110
    );
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(br#"{ "LastInventorySync":1, "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Item000"}], "XPInfo":[] }"#)
        .unwrap();
    session.fake.set_game_read(InventoryRead {
        facts: Some(facts),
        ..Default::default()
    });
    session.set_mode(AccessMode::Full);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let base = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    session.query(base.clone());
    session.query(CollectionQuery {
        page: 2,
        ..base.clone()
    });
    assert_eq!(session.collection().query.page, 2);
    session.query(CollectionQuery {
        mastery: MasteryFilter::Unmastered,
        page: 2,
        ..base
    });
    assert_eq!(session.collection().query.page, 1);
    assert_eq!(session.collection().matching, 110);
    session.query(CollectionQuery::default());
    assert_eq!(session.collection().total_entries, 0);
}

#[test]
fn catalogue_checklist_omits_generated_recipe_aliases() {
    let index = catalog(br#"[{"uniqueName":"/Lotus/Powersuits/Fixture/TestPrime","name":"Test Prime","category":"Warframes","type":"Warframe","components":[{"uniqueName":"/Lotus/Powersuits/Fixture/TestPrimeChassisComponent","name":"Chassis","tradable":true,"ducats":45}]}]"#);
    let component = "/Lotus/Powersuits/Fixture/TestPrimeChassisComponent";
    let alias = "/Lotus/Powersuits/Fixture/TestPrimeChassisBlueprint";
    assert!(
        index.resolve(alias).is_some(),
        "legacy recipe lookup still resolves aliases"
    );
    let mut session = Session::start(FakeBackend::new().with_catalog(index));
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    assert!(ids(&session.collection().rows).contains(&component));
    assert!(!ids(&session.collection().rows).contains(&alias));
}

#[test]
fn late_catalogue_and_latest_live_xp_regrade_the_checklist() {
    use runtime::collection::{ChecklistMastery, ChecklistOwnership};
    let path = "/Lotus/Powersuits/Fixture/Sold";
    let json = br#"[{"uniqueName":"/Lotus/Powersuits/Fixture/Sold","name":"Sold frame","category":"Warframes","type":"Warframe","masterable":true}]"#;
    let facts = |xp: u32| {
        let payload = format!(
            r#"{{"LastInventorySync":1,"Suits":[],"LongGuns":[{{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}}],"XPInfo":[{{"ItemType":"{path}","XP":{xp}}}]}}"#
        );
        InventoryJsonDecoder::default()
            .decode_with_facts(payload.as_bytes())
            .unwrap()
            .1
    };
    let rows = vec![
        row(path, "Sold frame", Category::Frame, 0),
        row(BRATON, "Braton", Category::Weapon, 1),
    ];
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_item_data();
    fake.script_catalog(Ok(catalog_read(json, NOW, CatalogLoadSource::Network)));
    fake.hold_fetches(true);
    fake.set_game_read(InventoryRead {
        rows: rows.clone(),
        facts: Some(facts(900_000)),
        ..Default::default()
    });
    let mut session = Session::start(fake);
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert!(!session.collection().checklist_verified);
    session.fake.hold_fetches(false);
    wait_until("late catalogue", || session.collection().checklist_verified);
    let sold = by_id(&session.collection().rows, path).clone();
    assert_eq!(sold.checklist_ownership, ChecklistOwnership::Unowned);
    assert_eq!(sold.checklist_mastery, ChecklistMastery::Mastered);
    session
        .fake
        .fail_inventory(Some(BackendError::Unavailable("offline".into())));
    assert!(matches!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_mastery,
        ChecklistMastery::Mastered
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    let retained = session.collection().checklist_group_progress.clone();
    assert_eq!(
        retained.get(&ChecklistGroup::Warframes).unwrap().mastered,
        1
    );
    assert_eq!(
        session.collection().inventory,
        runtime::collection::RefreshState::Failed
    );
    session.fake.fail_inventory(None);
    let (_, partial) = InventoryJsonDecoder::default().decode_with_facts(br#"{
        "LastInventorySync":1,"Suits":[],
        "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}],
        "XPInfo":[{"ItemType":"/Lotus/Powersuits/Fixture/Sold","XP":900000},{"ItemType":null,"XP":1}]
    }"#).unwrap();
    session.fake.set_game_read(InventoryRead {
        rows: rows.clone(),
        facts: Some(partial),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_mastery,
        ChecklistMastery::Mastered
    );
    session.fake.set_game_read(InventoryRead {
        rows: rows.clone(),
        facts: Some(facts(0)),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_mastery,
        ChecklistMastery::Unmastered
    );
    session.fake.set_game_read(InventoryRead {
        rows,
        facts: None,
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let sold = by_id(&session.collection().rows, path).clone();
    assert_eq!(sold.checklist_ownership, ChecklistOwnership::Unknown);
    assert_eq!(sold.checklist_mastery, ChecklistMastery::Unknown);
    session.query(CollectionQuery {
        catalogue: true,
        ownership: Ownership::Mastered,
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 0);
    session.fake.set_game_read(InventoryRead {
        rows: vec![
            row(path, "Sold frame", Category::Frame, 0),
            row(BRATON, "Braton", Category::Weapon, 1),
        ],
        facts: Some(facts(900_000)),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(session.collection().checklist_counts.mastered, 1);
    session.query(CollectionQuery::default());
    session.set_mode(AccessMode::Companion);
    let counts = session.collection().checklist_counts;
    assert_eq!((counts.owned, counts.unowned, counts.mastered), (0, 0, 0));
    assert_eq!(counts.unknown, 2);
    let progress = session.collection().checklist_group_progress.clone();
    let frame = progress.get(&ChecklistGroup::Warframes).unwrap();
    assert_eq!(
        (frame.owned, frame.unowned, frame.unknown, frame.mastered),
        (0, 0, 1, 0)
    );
    assert_eq!(frame.mastery_unknown, 1);
    session.set_mode(AccessMode::Full);
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_mastery,
        ChecklistMastery::Unknown
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_ownership,
        ChecklistOwnership::Unknown
    );
}

#[test]
fn catalogue_query_preserves_priced_holdings_totals() {
    let mut session = priced_session(AccessMode::Full);
    let before = session.collection().totals;
    assert_eq!(before.priced, 3);
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    assert_eq!(session.collection().totals, before);
}

#[test]
fn real_catalogue_relic_path_uses_misc_section_coverage() {
    use runtime::collection::ChecklistOwnership;
    let missing = "/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze";
    let held = "/Lotus/Types/Game/Projections/T1VoidProjectionAxiB1Bronze";
    let index = catalog(br#"[
        {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA1Bronze","name":"Axi A1 Relic","category":"Relics","type":"Relic"},
        {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiB1Bronze","name":"Axi B1 Relic","category":"Relics","type":"Relic"}
    ]"#);
    let decode = |misc: serde_json::Value| {
        let payload = serde_json::json!({"LastInventorySync":1,
            "LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}],
            "MiscItems":misc, "XPInfo":[]});
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&index)
            .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        InventoryRead {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Some(facts),
            ..Default::default()
        }
    };
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(index.clone());
    fake.set_game_read(decode(serde_json::json!([{"ItemType":held,"ItemCount":2}])));
    let mut session = Session::start(fake);
    let query = CollectionQuery {
        catalogue: true,
        category: Some(Category::Relic),
        ..Default::default()
    };
    session.query(query.clone());
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, missing).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    assert_eq!(
        by_id(&session.collection().rows, held).checklist_ownership,
        ChecklistOwnership::Owned
    );
    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        ..query.clone()
    });
    assert_eq!(ids(&session.collection().rows), [missing]);
    session
        .fake
        .set_game_read(decode(serde_json::json!([{"ItemType":null}])));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(session.collection().matching, 0);
    session.query(query);
    assert_eq!(
        by_id(&session.collection().rows, missing).checklist_ownership,
        ChecklistOwnership::Unknown
    );
}

#[test]
fn item_data_worker_panics_report_health_and_allow_retry() {
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW)
        .with_cached_relic_catalog(relic_index(), NOW)
        .with_cached_prices(current_table(DUMP));
    fake.script_catalog(Ok(catalog_read(
        DUCAT_CATALOG,
        NOW,
        CatalogLoadSource::Network,
    )));
    fake.script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    fake.script_price_dump(Ok(current_table(DUMP)));
    let mut session = Session::start(fake);
    wait_until("the cached data", || {
        session.health().catalog.state == HealthState::Ready
            && session.health().prices.state == HealthState::Ready
            && session.collection().relic_catalog.is_some()
    });
    session.fake.panic_item_fetches(true);
    assert!(matches!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(_)))
    ));
    assert!(
        session
            .health()
            .catalog
            .message
            .contains("failed unexpectedly")
    );
    session.fake.panic_item_fetches(false);
    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Done
    );
}

#[test]
fn a_panicking_price_worker_finishes_waiters_and_allows_retry() {
    let mut session = pricing_session(
        vec![row("/a", "Serration", Category::Resource, 1)],
        table(DUMP),
    );
    session.fake.panic_price_lookups(true);
    assert_eq!(
        price_rows(&mut session, &["/a"]),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert!(
        session
            .health()
            .prices
            .message
            .contains("failed unexpectedly")
    );
    assert!(session.collection().pricing.is_none());
    session.fake.panic_price_lookups(false);
    session
        .fake
        .script_price("Serration", PriceLookup::Priced(44));
    assert_eq!(price_rows(&mut session, &["/a"]), Outcome::Done);
}

#[test]
fn progress_counts_the_full_checklist_across_search_and_pagination() {
    let entries = (0..70).map(|i| format!(
        r#"{{"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Fixture{i}","name":"Fixture {i}","category":"Primary","type":"Rifle","masterable":true}}"#
    )).collect::<Vec<_>>().join(",");
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_catalog(catalog(format!("[{entries}]").as_bytes())),
    );
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    let first = session.collection();
    assert_eq!(first.total_entries, 70);
    assert_eq!(first.rows.len(), 48);
    let counts = first
        .checklist_group_progress
        .get(&ChecklistGroup::Primary)
        .unwrap();
    assert_eq!((counts.unknown, counts.mastery_unknown), (70, 70));
    let original = first.checklist_group_progress.clone();
    session.query(CollectionQuery {
        catalogue: true,
        page: 2,
        ..Default::default()
    });
    assert_eq!(session.collection().rows.len(), 22);
    assert!(Arc::ptr_eq(
        &original,
        &session.collection().checklist_group_progress
    ));
    session.query(CollectionQuery {
        catalogue: true,
        search: "Fixture 2".into(),
        ..Default::default()
    });
    assert!(session.collection().matching < 70);
    assert!(Arc::ptr_eq(
        &original,
        &session.collection().checklist_group_progress
    ));
}

#[test]
fn verified_weapon_sections_drive_unowned_filters_and_category_progress() {
    use runtime::collection::{ChecklistMastery, ChecklistOwnership};

    const SOLD: &str = "/Lotus/Weapons/Tenno/Rifle/Boltor";
    const PISTOL: &str = "/Lotus/Weapons/Tenno/Pistol/Lato";
    const MELEE: &str = "/Lotus/Weapons/Tenno/Melee/Skana";
    const MODULAR: &str = "/Lotus/Weapons/Ostron/Melee/TipOne";
    const SENTINEL: &str = "/Lotus/Weapons/Tenno/SentinelWeapons/Test";
    const PRIME: &str = "/Lotus/Weapons/Tenno/Rifle/BratonPrime";
    const BARREL: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrel";
    const STOCK: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeStock";
    const BLUEPRINT: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";

    let index = catalog(br#"[
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Boltor","name":"Boltor","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Lato","name":"Lato","type":"Pistol","category":"Secondary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Melee/Skana","name":"Skana","type":"Melee","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/TipOne","name":"Balla","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/SentinelWeapons/Test","name":"Sentinel","type":"Companion Weapon","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/BratonPrime","name":"Braton Prime","type":"Rifle","category":"Primary","masterable":true,
       "components":[
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrel","name":"Barrel","tradable":true,"ducats":15},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/BratonPrimeStock","name":"Stock","tradable":true,"ducats":25},
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":25}
       ]}
    ]"#);
    let decode = |payload: &serde_json::Value| {
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&index)
            .decode_with_facts(&serde_json::to_vec(payload).unwrap())
            .unwrap();
        InventoryRead {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Some(facts),
            ..Default::default()
        }
    };
    let mut payload = serde_json::json!({
        "LastInventorySync": 1,
        "LongGuns": [{"ItemType":BRATON}],
        "Pistols": [], "Melee": [],
        "MiscItems": [{"ItemType": BARREL, "ItemCount": 2}],
        "Recipes": [], "PendingRecipes": [],
        "XPInfo": [{"ItemType": SOLD, "XP": 450000}]
    });
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(index.clone());
    fake.set_game_read(decode(&payload));
    let mut session = Session::start(fake);
    let query = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    session.query(query.clone());
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let result = session.collection();
    assert_eq!(
        by_id(&result.rows, SOLD).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    assert_eq!(
        by_id(&result.rows, SOLD).checklist_mastery,
        ChecklistMastery::Mastered
    );
    assert_eq!(by_id(&result.rows, BARREL).quantity, 2);
    assert_eq!(
        by_id(&result.rows, BARREL).checklist_ownership,
        ChecklistOwnership::Owned
    );
    for path in [PISTOL, MELEE, PRIME, STOCK, BLUEPRINT] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            ChecklistOwnership::Unowned,
            "{path}"
        );
    }
    for path in [MODULAR, SENTINEL] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            ChecklistOwnership::Unknown,
            "{path}"
        );
    }
    let group_progress = result.checklist_group_progress.clone();
    let primary = group_progress.get(&ChecklistGroup::Primary).unwrap();
    let secondary = group_progress.get(&ChecklistGroup::Secondary).unwrap();
    let melee = group_progress.get(&ChecklistGroup::Melee).unwrap();
    let other = group_progress.get(&ChecklistGroup::OtherWeapons).unwrap();
    assert_eq!(
        (
            secondary.unowned,
            melee.unowned,
            melee.unknown,
            other.unknown
        ),
        (1, 1, 1, 1)
    );
    assert_eq!((primary.owned, primary.unowned, primary.unknown), (1, 2, 0));
    let parts = group_progress.get(&ChecklistGroup::PrimeParts).unwrap();
    assert_eq!((parts.owned, parts.unowned, parts.unknown), (1, 2, 0));

    session.query(CollectionQuery {
        category: Some(Category::Weapon),
        ownership: Ownership::Missing,
        search: "Boltor".into(),
        ..query.clone()
    });
    assert_eq!(ids(&session.collection().rows), [SOLD]);
    assert!(Arc::ptr_eq(
        &group_progress,
        &session.collection().checklist_group_progress
    ));
    session.query(CollectionQuery {
        checklist_group: Some(ChecklistGroup::Primary),
        ownership: Ownership::Missing,
        mastery: MasteryFilter::Mastered,
        ..query.clone()
    });
    assert_eq!(ids(&session.collection().rows), [SOLD]);
    assert!(Arc::ptr_eq(
        &group_progress,
        &session.collection().checklist_group_progress
    ));
    session.query(CollectionQuery {
        category: Some(Category::PrimePart),
        ownership: Ownership::Missing,
        ..query.clone()
    });
    let result = session.collection();
    assert_eq!(result.matching, 2);
    assert!(ids(&result.rows).contains(&STOCK));
    assert!(ids(&result.rows).contains(&BLUEPRINT));

    session
        .fake
        .fail_inventory(Some(BackendError::Unavailable("offline".into())));
    assert!(matches!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Failed(_)
    ));
    assert_eq!(
        session.collection().checklist_group_progress[&ChecklistGroup::Primary].unowned,
        2
    );
    session.fake.fail_inventory(None);
    payload["LongGuns"] = serde_json::json!([{"ItemType":BRATON},{"ItemType":null}]);
    payload.as_object_mut().unwrap().remove("Pistols");
    payload.as_object_mut().unwrap().remove("PendingRecipes");
    payload["MiscItems"] = serde_json::json!([]);
    session.fake.set_game_read(decode(&payload));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.query(query);
    let result = session.collection();
    assert_eq!(
        by_id(&result.rows, BRATON).checklist_ownership,
        ChecklistOwnership::Owned
    );
    for path in [SOLD, PISTOL, PRIME, BLUEPRINT] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            ChecklistOwnership::Unknown,
            "{path}"
        );
    }
    for path in [MELEE, BARREL, STOCK] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            ChecklistOwnership::Unowned,
            "{path}"
        );
    }
    assert_eq!(
        by_id(&result.rows, SOLD).checklist_mastery,
        ChecklistMastery::Mastered
    );
}

#[test]
fn checklist_weapon_groups_and_progress_share_all_rows() {
    use runtime::collection::ChecklistGroup as G;

    let primary = (0..50)
        .map(|i| format!(
            r#"{{"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Fixture{i}","name":"Primary {i:02}","category":"Primary","type":"Rifle","masterable":true}}"#
        ))
        .collect::<Vec<_>>()
        .join(",");
    let catalog_json = format!(
        r#"[
        {primary},
        {{"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Lato","name":"Lato","category":"Secondary","type":"Pistol","masterable":true}},
        {{"uniqueName":"/Lotus/Weapons/Orokin/BallasSword","name":"Paracesis","category":"Melee","type":"Rifle","masterable":true}},
        {{"uniqueName":"/Lotus/Powersuits/Archwing/Odonata","name":"Odonata","category":"Archwing","type":"Archwing","masterable":true}},
        {{"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Primary/Agun","name":"Arbucep","category":"Arch-Gun","type":"Arch-Gun","masterable":true}},
        {{"uniqueName":"/Lotus/Weapons/Tenno/Archwing/Melee/Asword","name":"Agkuza","category":"Arch-Melee","type":"Arch-Melee","masterable":true}},
        {{"uniqueName":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser","name":"Burst Laser","category":"Primary","type":"Companion Weapon","masterable":true}},
        {{"uniqueName":"/Lotus/Powersuits/EntratiMech/Mech","name":"Voidrig","category":"Necramech","type":"Necramech","masterable":true}}
    ]"#
    );
    let saved_weapon = "/Lotus/Weapons/Unknown/PreviouslySaved";
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Overlay))
        .with_saved_read(saved(vec![
            row(saved_weapon, "Saved weapon", Category::Weapon, 1),
            row(
                "/Lotus/Powersuits/Archwing/Odonata",
                "Saved Archwing",
                Category::Frame,
                1,
            ),
            row(
                "/Lotus/Weapons/Tenno/Archwing/Melee/Asword",
                "Saved Arch-melee",
                Category::Weapon,
                1,
            ),
        ]))
        .with_catalog(catalog(catalog_json.as_bytes()));
    let mut session = Session::start(fake);
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    let first = session.collection();
    assert_eq!(first.total_entries, 58);
    let progress = first.checklist_group_progress.clone();
    assert_eq!(
        progress
            .values()
            .map(|c| c.owned + c.unowned + c.unknown)
            .sum::<usize>(),
        first.total_entries
    );
    assert_eq!(progress[&G::Primary].unknown, 50);
    assert_eq!(progress[&G::Secondary].unknown, 1);
    assert_eq!(progress[&G::Melee].unknown, 1);
    assert_eq!(progress[&G::Archwing].unknown, 3);
    assert_eq!(progress[&G::OtherWeapons].unknown, 2);
    assert_eq!(progress[&G::Warframes].unknown, 1);

    let query = CollectionQuery {
        catalogue: true,
        checklist_group: Some(G::Primary),
        ..Default::default()
    };
    session.query(query.clone());
    session.query(CollectionQuery { page: 2, ..query });
    assert_eq!(session.collection().query.page, 2);
    assert_eq!(session.collection().rows.len(), 2);

    for (group, expected) in [
        (G::Secondary, "/Lotus/Weapons/Tenno/Pistol/Lato"),
        (G::Melee, "/Lotus/Weapons/Orokin/BallasSword"),
        (G::Archwing, "/Lotus/Powersuits/Archwing/Odonata"),
        (G::Archwing, "/Lotus/Weapons/Tenno/Archwing/Primary/Agun"),
        (G::OtherWeapons, saved_weapon),
        (G::Warframes, "/Lotus/Powersuits/EntratiMech/Mech"),
    ] {
        session.query(CollectionQuery {
            catalogue: true,
            checklist_group: Some(group),
            page: 2,
            ..Default::default()
        });
        let slice = session.collection();
        assert_eq!(slice.query.page, 1);
        assert!(ids(&slice.rows).contains(&expected));
        assert!(slice.rows.iter().all(|row| row.checklist_group == group));
        assert!(Arc::ptr_eq(&progress, &slice.checklist_group_progress));
    }

    session.query(CollectionQuery {
        catalogue: true,
        checklist_group: Some(G::Archwing),
        ..Default::default()
    });
    let archwings = session.collection();
    assert_eq!(archwings.matching, 3);
    for id in [
        "/Lotus/Powersuits/Archwing/Odonata",
        "/Lotus/Weapons/Tenno/Archwing/Primary/Agun",
        "/Lotus/Weapons/Tenno/Archwing/Melee/Asword",
    ] {
        assert!(ids(&archwings.rows).contains(&id));
    }

    session.query(CollectionQuery {
        catalogue: true,
        checklist_group: Some(G::Archwing),
        search: "Agkuza".into(),
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 1);
    assert_eq!(session.collection().rows[0].checklist_group, G::Archwing);
    assert!(Arc::ptr_eq(
        &progress,
        &session.collection().checklist_group_progress
    ));
}

#[test]
fn checklist_external_upgrades_and_catalogue_exceptions_preserve_evidence() {
    use runtime::collection::{ChecklistMastery as M, ChecklistOwnership as O};
    const AUGMENT: &str = "/Lotus/Powersuits/Trinity/LinkAugmentCard";
    const STANCE: &str = "/Lotus/Weapons/Tenno/Melee/MeleeTrees/GlaiveCmbTwoMeleeTree";
    const SENTINEL: &str = "/Lotus/Types/Sentinels/SentinelPrecepts/VoidBond/Copilot";
    const PET_MOD: &str =
        "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePrecepts/InfestedPredatorSpitAcidPrecept";
    const FOCUS: &str = "/Lotus/Upgrades/Focus/Tactic/Residual/MeleeXpFocusUpgrade";
    const AFFIX: &str = "/Lotus/Weapons/CrewShip/CrewShipInnateDamageRandomMod";
    const MUTAGEN: &str =
        "/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA";
    const FUR: &str = "/Lotus/Types/Game/CatbrowPet/Colors/CatbrowPetColorTertiaryEntrati";
    const BODY: &str =
        "/Lotus/Types/Game/CatbrowPet/BodyTypes/CatbrowPetRegularMaleBodyCustomization";
    const GENE: &str = "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignature";
    const GENE_STARTER: &str = "/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignatureStarterPack";
    const PET: &str = "/Lotus/Types/Friendly/Pets/CreaturePets/VulpineInfestedCatbrowPetPowerSuit";
    const OTHER_PET: &str = "/Lotus/Types/Game/CatbrowPet/MirrorCatbrowPetPowerSuit";
    const ENEMY: &str = "/Lotus/Powersuits/Brawler/SummonAvatarHostile";
    const ATLAS: &str = "/Lotus/Powersuits/Brawler/Brawler";
    const GRAKATA: &str = "/Lotus/Weapons/Grineer/Rifle/Grakata";
    let index = catalog(br#"[
      {"uniqueName":"/Lotus/Powersuits/Trinity/LinkAugmentCard","name":"Abating Link","category":"Mods","type":"Warframe Mod"},
      {"uniqueName":"/Lotus/Weapons/Tenno/Melee/MeleeTrees/GlaiveCmbTwoMeleeTree","name":"Astral Twilight","category":"Mods","type":"Stance Mod"},
      {"uniqueName":"/Lotus/Types/Sentinels/SentinelPrecepts/VoidBond/Copilot","name":"Aerial Bond","category":"Mods","type":"Companion Mod"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePrecepts/InfestedPredatorSpitAcidPrecept","name":"Acidic Spittle","category":"Mods","type":"Companion Mod"},
      {"uniqueName":"/Lotus/Upgrades/Focus/Tactic/Residual/MeleeXpFocusUpgrade","name":"Affinity Spike","category":"Mods","type":"Focus Way"},
      {"uniqueName":"/Lotus/Weapons/CrewShip/CrewShipInnateDamageRandomMod","name":"Unfused Artifact","category":"Mods","type":"Railjack Mod"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/CreaturePetParts/Deimos/InfestedCritterMutagenA","name":"Adra Mutagen","category":"Pets","type":"Pet Parts"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/Colors/CatbrowPetColorTertiaryEntrati","name":"Alchemy Black","category":"Skins","type":"Fur Color"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/BodyTypes/CatbrowPetRegularMaleBodyCustomization","name":"Helmet Or Syandana","category":"Skins","type":"Skin"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignature","name":"Kavat Genetic Code","category":"Misc","type":"Pet Resource"},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/CatbrowGeneticSignatureStarterPack","name":"Kavat Genetic Code","category":"Misc","type":"Pet Resource"},
      {"uniqueName":"/Lotus/Types/Friendly/Pets/CreaturePets/VulpineInfestedCatbrowPetPowerSuit","name":"Sly Vulpaphyla","category":"Pets","type":"Pets","masterable":true},
      {"uniqueName":"/Lotus/Types/Game/CatbrowPet/MirrorCatbrowPetPowerSuit","name":"Adarza Kavat","category":"Pets","type":"Pets","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Brawler/SummonAvatarHostile","name":"Tomb Guardian","category":"Enemy","type":"Warframe"},
      {"uniqueName":"/Lotus/Powersuits/Brawler/Brawler","name":"Atlas","category":"Warframes","type":"Warframe","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Grineer/Rifle/Grakata","name":"Grakata","category":"Primary","type":"Rifle","masterable":true}
    ]"#);
    let decode = |payload: &serde_json::Value| {
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&index)
            .decode_with_facts(&serde_json::to_vec(payload).unwrap())
            .unwrap();
        InventoryRead {
            rows: snapshot.entries().iter().map(CollectionRow::from).collect(),
            facts: Some(facts),
            ..Default::default()
        }
    };
    let mut payload = serde_json::json!({
        "LastInventorySync":1, "Suits":[{"ItemType":ATLAS}, {"ItemType":ENEMY}], "LongGuns":[{"ItemType":GRAKATA}],
        "KubrowPets":[{"ItemType":PET}], "MiscItems":[{"ItemType":BODY,"ItemCount":1}, {"ItemType":GENE,"ItemCount":3}],
        "RawUpgrades":[{"ItemType":AUGMENT,"ItemCount":2}], "Upgrades":[],
        "XPInfo":[{"ItemType":PET,"XP":900000}]
    });
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(index.clone());
    fake.set_game_read(decode(&payload));
    let mut session = Session::start(fake);
    let query = CollectionQuery {
        catalogue: true,
        ..Default::default()
    };
    session.query(query.clone());
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let result = session.collection();
    assert_eq!(result.total_entries, 15);
    assert!(!ids(&result.rows).contains(&ENEMY));
    assert_eq!(by_id(&result.rows, AUGMENT).checklist_ownership, O::Owned);
    for path in [STANCE, SENTINEL, PET_MOD] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            O::Unowned,
            "{path}"
        );
    }
    for path in [FOCUS, AFFIX, OTHER_PET] {
        assert_eq!(
            by_id(&result.rows, path).checklist_ownership,
            O::Unknown,
            "{path}"
        );
    }
    assert_eq!(by_id(&result.rows, PET).checklist_ownership, O::Owned);
    assert_eq!(by_id(&result.rows, PET).checklist_mastery, M::Mastered);
    assert_eq!(by_id(&result.rows, ATLAS).checklist_ownership, O::Owned);
    assert_eq!(by_id(&result.rows, GRAKATA).checklist_ownership, O::Owned);
    assert_eq!(
        by_id(&result.rows, MUTAGEN).checklist_group,
        ChecklistGroup::Resources
    );
    assert_eq!(
        by_id(&result.rows, FUR).checklist_group,
        ChecklistGroup::Unclassified
    );
    assert_eq!(
        by_id(&result.rows, BODY).checklist_group,
        ChecklistGroup::Unclassified
    );
    assert_eq!(by_id(&result.rows, BODY).checklist_ownership, O::Owned);
    assert_eq!(
        by_id(&result.rows, BODY).checklist_mastery,
        M::NotApplicable
    );
    for path in [GENE, GENE_STARTER] {
        assert_eq!(
            by_id(&result.rows, path).checklist_group,
            ChecklistGroup::Resources
        );
    }
    assert_eq!(by_id(&result.rows, GENE).checklist_ownership, O::Owned);
    assert_eq!(
        by_id(&result.rows, GENE_STARTER).checklist_ownership,
        O::Unknown
    );
    assert_eq!(
        result.checklist_group_progress[&ChecklistGroup::Resources].owned,
        1
    );
    assert_eq!(
        result.checklist_group_progress[&ChecklistGroup::Resources].unknown,
        2
    );
    assert_eq!(
        result.checklist_group_progress[&ChecklistGroup::Companions].owned,
        1
    );
    assert_eq!(
        result.checklist_group_progress[&ChecklistGroup::Companions].unknown,
        1
    );
    assert_eq!(
        result.checklist_group_progress[&ChecklistGroup::Mods].unowned,
        3
    );
    session.query(CollectionQuery {
        checklist_group: Some(ChecklistGroup::Mods),
        ownership: Ownership::Missing,
        ..query.clone()
    });
    assert_eq!(session.collection().matching, 3);
    session.query(CollectionQuery::default());
    assert!(
        ids(&session.collection().rows).contains(&ENEMY),
        "holdings remain unchanged"
    );
    for malformed in [
        serde_json::Value::Null,
        serde_json::json!([{"ItemType":null}]),
        serde_json::json!([{"ItemType":"/Lotus/Upgrades/Mods/Example/Overflow","ItemCount":4294967296u64}]),
    ] {
        payload["Upgrades"] = malformed;
        session.fake.set_game_read(decode(&payload));
        assert_eq!(
            session.run(CollectionIntent::RefreshInventory),
            Outcome::Done
        );
        session.query(query.clone());
        let result = session.collection();
        assert_eq!(by_id(&result.rows, AUGMENT).checklist_ownership, O::Owned);
        assert_eq!(by_id(&result.rows, STANCE).checklist_ownership, O::Unknown);
        assert_eq!(by_id(&result.rows, PET).checklist_mastery, M::Mastered);
    }
    payload.as_object_mut().unwrap().remove("Upgrades");
    session.fake.set_game_read(decode(&payload));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, SENTINEL).checklist_ownership,
        O::Unknown
    );
    payload["RawUpgrades"] = serde_json::json!([{"ItemType":null}]);
    payload["Upgrades"] =
        serde_json::json!([{"ItemType":STANCE, "UpgradeFingerprint":"{\"lvl\":4}"}]);
    session.fake.set_game_read(decode(&payload));
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let result = session.collection();
    assert_eq!(
        result
            .rows
            .iter()
            .find(|row| row.catalog_path() == STANCE)
            .unwrap()
            .checklist_ownership,
        O::Owned
    );
    assert_eq!(
        by_id(&result.rows, SENTINEL).checklist_ownership,
        O::Unknown
    );
}

#[test]
fn old_saved_archwing_rows_do_not_claim_a_split_without_catalogue_metadata() {
    use runtime::collection::ChecklistOwnership;
    let suit = "/Lotus/Powersuits/Archwing/Odonata";
    let gun = "/Lotus/Weapons/Tenno/Archwing/Primary/Agun";
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_saved_read(saved(vec![
                row(suit, "Saved suit", Category::Frame, 1),
                row(gun, "Saved weapon", Category::Weapon, 1),
            ])),
    );
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    let slice = session.collection();
    assert_eq!(slice.total_entries, 2);
    assert_eq!(
        by_id(&slice.rows, suit).checklist_group,
        ChecklistGroup::Warframes
    );
    assert_eq!(
        by_id(&slice.rows, gun).checklist_group,
        ChecklistGroup::OtherWeapons
    );
    assert_eq!(
        by_id(&slice.rows, suit).checklist_ownership,
        ChecklistOwnership::Unknown
    );
    assert!(
        !slice
            .checklist_group_progress
            .contains_key(&ChecklistGroup::Archwing)
    );
}

#[test]
fn prime_part_absence_uses_complete_inventory_sections() {
    use runtime::collection::ChecklistOwnership;
    let path = "/Lotus/Types/Recipes/Suits/PrimeFrameSystemsBlueprint";
    let barrel = "/Lotus/Types/Recipes/Weapons/WeaponParts/AcceltraPrimeBarrel";
    let index = catalog(br#"[
      {"uniqueName":"/Lotus/Powersuits/PrimeFrame/PrimeFrame","name":"Fixture Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/Suits/PrimeFrameSystemsBlueprint","name":"Systems","tradable":true,"ducats":45}]},
      {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/AcceltraPrime","name":"Acceltra Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/AcceltraPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}]}
    ]"#);
    let decode = |payload: &[u8]| {
        InventoryJsonDecoder::default()
            .decode_with_facts(payload)
            .unwrap()
            .1
    };
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(index);
    fake.set_game_read(InventoryRead {
        facts: Some(decode(
            br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"MiscItems":[],"Recipes":[],"PendingRecipes":[]}"#,
        )),
        ..InventoryRead::default()
    });
    let mut session = Session::start(fake);
    session.query(CollectionQuery {
        catalogue: true,
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    assert_eq!(
        by_id(&session.collection().rows, barrel).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    session.fake.set_game_read(InventoryRead {
        facts: Some(decode(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"MiscItems":[]}"#)),
        ..InventoryRead::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        by_id(&session.collection().rows, path).checklist_ownership,
        ChecklistOwnership::Unknown
    );
}

#[test]
fn arcane_checklist_excludes_internal_listeners_and_groups_ranks() {
    use runtime::collection::ChecklistOwnership;
    const PATH: &str = "/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceOnCast";
    let index = catalog(br#"[
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceOnCast","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility1Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility2Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility3Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"},
      {"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/NoCostCastChanceAbility4Listener","name":"Arcane Steadfast","category":"Arcanes","type":"Warframe Arcane"}
    ]"#);
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(br#"{"LastInventorySync":1,"LongGuns":[{"ItemType":"/Lotus/Weapons/Tenno/Rifle/Fixture"}],"RawUpgrades":[],"Upgrades":[]}"#)
        .unwrap();
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_catalog(index),
    );
    let query = CollectionQuery {
        catalogue: true,
        search: "Arcane Steadfast".into(),
        ..Default::default()
    };
    session.query(query.clone());
    assert_eq!(session.collection().matching, 1);
    assert_eq!(
        session.collection().rows[0].checklist_ownership,
        ChecklistOwnership::Unknown
    );
    session.fake.set_game_read(InventoryRead {
        facts: Some(facts.clone()),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    assert_eq!(
        session.collection().rows[0].checklist_ownership,
        ChecklistOwnership::Unowned
    );
    assert_eq!(session.collection().checklist_counts.unowned, 1);
    let holdings = vec![
        CollectionRow {
            rank: None,
            max_rank: Some(5),
            equipped: Some(1),
            ..row(PATH, "Arcane Steadfast", Category::Arcane, 3)
        },
        CollectionRow {
            rank: Some(5),
            max_rank: Some(5),
            equipped: Some(0),
            ..row(
                &format!("{PATH}#5"),
                "Arcane Steadfast",
                Category::Arcane,
                1,
            )
        },
    ];
    session.fake.set_game_read(InventoryRead {
        rows: holdings.clone(),
        facts: Some(facts),
        ..Default::default()
    });
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let slice = session.collection();
    assert_eq!(slice.matching, 1);
    let card = &slice.rows[0];
    assert_eq!(
        (card.checklist_ownership, card.quantity, card.equipped),
        (ChecklistOwnership::Owned, 4, Some(1))
    );
    assert_eq!(card.rank_counts, [(0, 3), (5, 1)]);
    assert_eq!(slice.checklist_counts.owned, 1);
    session.query(CollectionQuery {
        ownership: Ownership::Missing,
        ..query.clone()
    });
    assert_eq!(session.collection().matching, 0);
    session.query(CollectionQuery {
        catalogue: false,
        ..Default::default()
    });
    assert_eq!(session.collection().rows.len(), 2);
    assert!(
        session
            .collection()
            .rows
            .iter()
            .all(|row| row.rank_counts.is_empty())
    );
}

#[test]
fn refreshed_catalogue_redescribes_held_ranked_items_without_inventory_refresh() {
    const PATH: &str = "/Lotus/Upgrades/CosmeticEnhancers/Utility/FutureArcane";
    const OLD: &[u8] = br#"[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/FutureArcane","name":"Old Arcane","category":"Arcanes"}]"#;
    const NEW: &[u8] = br#"[{"uniqueName":"/Lotus/Upgrades/CosmeticEnhancers/Utility/FutureArcane","name":"New Arcane","category":"Arcanes","imageName":"New.png","fusionLimit":5}]"#;
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(OLD), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    let mut held = row(&format!("{PATH}#3"), "Internal Name", Category::Arcane, 2);
    held.rank = Some(3);
    fake.set_game_read(saved(vec![held]));
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    session.query(CollectionQuery {
        catalogue: true,
        search: "Old Arcane".into(),
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 1);
    session.fake.script_catalog(Ok(catalog_read(
        NEW,
        NOW + HOUR,
        CatalogLoadSource::Network,
    )));
    session
        .fake
        .script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    session.fake.script_price_dump(Ok(current_table(DUMP)));
    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Done
    );
    assert_eq!(session.collection().matching, 0);
    session.query(CollectionQuery {
        catalogue: true,
        search: "New Arcane".into(),
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 1);
    let found = &session.collection().rows[0];
    assert_eq!(found.name, "New Arcane");
    assert_eq!(found.quantity, 2);
    assert_eq!(found.image_name.as_deref(), Some("New.png"));
    assert_eq!(found.rank, Some(3));
    assert_eq!(found.max_rank, Some(5));
}

#[test]
fn refreshed_official_name_and_art_describe_unclassified_held_resource() {
    const PATH: &str = "/Lotus/Types/Future/ExampleItem";
    let fake = all_item_data_fake()
        .with_cached_catalog(catalog(DUCAT_CATALOG), NOW - HOUR)
        .with_cached_relic_catalog(relic_index(), NOW - HOUR)
        .with_cached_prices(current_table(DUMP));
    fake.set_game_read(saved(vec![row(
        PATH,
        "Example Item",
        Category::Resource,
        3,
    )]));
    let mut session = Session::start(fake);
    session.wait_for_item_data([0, 0, 0]);
    assert_eq!(
        session.run(CollectionIntent::RefreshInventory),
        Outcome::Done
    );
    let mut index = CatalogIndex::from_wfcd_json(DUCAT_CATALOG).unwrap();
    index.merge_public_exports(
        br#"{"ExportWarframes":[{"uniqueName":"/Lotus/Powersuits/X","name":"X","productCategory":"Suits"}]}"#,
        br#"{"ExportWeapons":[{"uniqueName":"/Lotus/Weapons/X","name":"X","productCategory":"LongGuns"}]}"#,
        br#"{"ExportResources":[{"uniqueName":"/Lotus/Types/Future/ExampleItem","name":"Actual Resource","parentName":"/Lotus/Types/Future/NewResourceBase"}]}"#,
    ).unwrap();
    index.merge_public_artwork(br#"{"Manifest":[{"uniqueName":"/Lotus/Types/Future/ExampleItem","textureLocation":"/Lotus/Interface/Icons/Future.png!00_abc"}]}"#).unwrap();
    assert!(index.resolve(PATH).is_none());
    session.fake.script_catalog(Ok(CatalogRead {
        index: Some(Arc::new(index)),
        source: CatalogLoadSource::Network,
        fetched_unix: NOW + HOUR,
        coverage: None,
    }));
    session
        .fake
        .script_relic_catalog(Ok(relic_read(NOW, CatalogLoadSource::Network)));
    session.fake.script_price_dump(Ok(current_table(DUMP)));
    assert_eq!(
        session.run(CollectionIntent::RefreshItemData),
        Outcome::Done
    );
    session.query(CollectionQuery {
        catalogue: true,
        search: "Actual Resource".into(),
        ..Default::default()
    });
    assert_eq!(session.collection().matching, 1);
    let found = &session.collection().rows[0];
    assert_eq!(found.name, "Actual Resource");
    assert_eq!(found.quantity, 3);
    assert_eq!(found.category, Some(Category::Resource));
    assert!(
        found
            .image_name
            .as_deref()
            .is_some_and(|s| s.starts_with("deimg-"))
    );
}
