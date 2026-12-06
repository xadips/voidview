//! Owned rivens, graded: the slice, its query, the data policy and the withdrawal on downgrade,
//! through the public API with the fake backend and scripted riven data. Fixtures are the riven
//! crate's synthetic export and sheet.

#[path = "common/wait.rs"]
pub mod wait;
use wait::wait_until;
#[path = "common/session.rs"]
pub mod session;
use session::Session;
#[path = "common/setup.rs"]
pub mod setup;
use setup::setup;
#[path = "common/lock.rs"]
pub mod lock;
#[path = "common/log.rs"]
pub mod log;
use log::{capture_logs, logged};

use std::sync::Arc;
use std::time::{Duration, Instant};

use local_store::SnapshotMeta;
use runtime::access::{AccessIntent, AccessMode};
use runtime::collection::{CollectionIntent, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::rivens::data::{
    Assessment, Grade, NegativeFit, ParseError, Rating, RivenClass, RivenExport, Sheet, SheetTab,
    Ungraded, formula,
};
use runtime::rivens::fake::ScriptedRivenData;
use runtime::rivens::{
    DATA_MAX_AGE, NO_SOURCE, RivensIntent, RivensQuery, RivensSlice, RivensSort, Stamped,
    VeiledCount,
};
use runtime::{BackendError, HealthState, Intent, IntentError, Outcome, SliceId};
use warframe_acquisition::{RivenHoldings, RivenRow};

const NOW: u64 = 1_785_000_000;
const DAY: u64 = 24 * 3_600;

const UPGRADES: &str = include_str!("../../riven/tests/fixtures/export_upgrades.json");
const WEAPONS: &str = include_str!("../../riven/tests/fixtures/export_weapons.json");

const BRATON: &str = "/Lotus/Weapons/Tenno/Rifle/Rifle";
const LEX: &str = "/Lotus/Weapons/Tenno/Pistol/LotusPistol";
const SKANA: &str = "/Lotus/Weapons/Tenno/Melee/Swords/Skana/Skana";
const UNLISTED: &str = "/Lotus/Weapons/Tenno/Pistol/Unlisted";

const CC: &str = "WeaponCritChanceMod";
const CD: &str = "WeaponCritDamageMod";
const FR: &str = "WeaponFireRateMod";
const ZOOM: &str = "WeaponZoomFovMod";
const CORRO: &str = "WeaponCorrosiveDamageMod";
const IMPACT: &str = "WeaponImpactDamageMod";
const RANGE: &str = "WeaponMeleeRangeIncMod";
const EFFICIENCY: &str = "WeaponMeleeComboEfficiencyMod";

// ---- log capture -------------------------------------------------------------------------

// ---- fixtures ----------------------------------------------------------------------------

fn export() -> Arc<RivenExport> {
    Arc::new(RivenExport::parse(UPGRADES.as_bytes(), WEAPONS.as_bytes()).expect("fixture export"))
}

fn sheet() -> Arc<Sheet> {
    Arc::new(
        Sheet::parse([
            (
                SheetTab::Primary,
                include_str!("../../riven/tests/fixtures/sheet_primary.csv"),
            ),
            (
                SheetTab::Secondary,
                include_str!("../../riven/tests/fixtures/sheet_secondary.csv"),
            ),
            (
                SheetTab::Melee,
                include_str!("../../riven/tests/fixtures/sheet_melee.csv"),
            ),
        ])
        .expect("fixture sheet"),
    )
}

fn stamped<T>(data: &Arc<T>, fetched_unix: u64) -> Stamped<T> {
    Stamped {
        data: Arc::clone(data),
        fetched_unix,
        export_modified_unix: [None; 2],
    }
}

/// Data whose caches hold fresh copies of both sources.
fn fresh_data() -> Arc<ScriptedRivenData> {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW - DAY)));
    data.set_cached_sheet(Some(stamped(&sheet(), NOW - DAY)));
    data
}

fn fingerprint(weapon: &str, buffs: &[(&str, f32)], curses: &[(&str, f32)]) -> String {
    let stat = |(tag, roll): &(&str, f32)| serde_json::json!({"Tag": tag, "Value": formula::raw_roll(*roll)});
    serde_json::json!({
        "compat": weapon, "lim": 0, "lvl": 8, "lvlReq": 12, "rerolls": 3, "pol": "AP_ATTACK",
        "buffs": buffs.iter().map(stat).collect::<Vec<_>>(),
        "curses": curses.iter().map(stat).collect::<Vec<_>>(),
    })
    .to_string()
}

fn row(class: RivenClass, text: String) -> RivenRow {
    RivenRow::new(class.item_type(), Some(text))
}

/// Four gradable rivens, a duplicate, a malformed one, a revealed one and three veiled stacks.
fn account() -> RivenHoldings {
    let braton = fingerprint(BRATON, &[(CD, 0.95), (CORRO, 0.9)], &[(ZOOM, 0.9)]);
    let rows = vec![
        row(RivenClass::Rifle, braton.clone()),
        row(RivenClass::Rifle, braton),
        row(
            RivenClass::Pistol,
            fingerprint(LEX, &[(CC, 0.2), (FR, 0.1)], &[(IMPACT, 0.3)]),
        ),
        row(
            RivenClass::Melee,
            fingerprint(
                SKANA,
                &[(CD, 0.5), (FR, 0.5), (RANGE, 0.5)],
                &[(EFFICIENCY, 0.5)],
            ),
        ),
        row(
            RivenClass::Pistol,
            fingerprint(UNLISTED, &[(CC, 0.99), (CD, 0.99)], &[]),
        ),
        RivenRow::new(RivenClass::Rifle.item_type(), Some("{not json".into())),
        RivenRow::new(
            RivenClass::Shotgun.item_type(),
            Some(r#"{"challenge":{"Type":"/x/RandomizedKill","Progress":1,"Required":4}}"#.into()),
        ),
    ];
    let veiled = [
        ("/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", 4),
        (
            "/Lotus/Upgrades/Mods/Randomized/RawModularMeleeRandomMod",
            1,
        ),
        (
            "/Lotus/Upgrades/Mods/Randomized/RawSentinelWeaponRandomMod",
            2,
        ),
        ("/Lotus/Upgrades/Mods/Randomized/RawNewThingRandomMod", 9),
    ]
    .into_iter()
    .map(|(path, count)| (path.to_owned(), count))
    .collect();
    RivenHoldings::new(rows, veiled)
}

fn read_with(rivens: RivenHoldings) -> InventoryRead {
    InventoryRead {
        meta: Some(SnapshotMeta::fake("live").expect("meta")),
        rivens: Some(rivens),
        ..InventoryRead::default()
    }
}

impl Session {
    fn start(fake: FakeBackend) -> Self {
        let fake = Arc::new(fake);
        let backends = fake.backends();
        Self::new(fake, backends)
    }

    fn full(data: &Arc<ScriptedRivenData>) -> Self {
        let data: Arc<dyn runtime::rivens::RivenData> = Arc::clone(data) as _;
        Self::start(
            FakeBackend::new()
                .with_setup(setup(AccessMode::Full))
                .with_riven_data(data),
        )
    }

    fn rivens(&self) -> Arc<RivensSlice> {
        Arc::clone(&self.runtime.snapshot().slices.rivens)
    }

    fn epoch(&self) -> u64 {
        self.runtime.snapshot().epoch(SliceId::Rivens).get()
    }

    fn health(&self) -> Arc<runtime::HealthSlice> {
        Arc::clone(&self.runtime.snapshot().slices.health)
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        let outcome = self.finish(id);
        self.settle();
        outcome
    }

    fn read(&mut self, rivens: RivenHoldings) -> Outcome {
        self.fake.set_game_read(read_with(rivens));
        self.run(CollectionIntent::RefreshInventory)
    }

    fn query(&mut self, query: RivensQuery) -> Arc<RivensSlice> {
        assert_eq!(self.run(RivensIntent::SetQuery(query)), Outcome::Done);
        self.rivens()
    }

    fn set_mode(&mut self, mode: AccessMode) {
        assert_eq!(self.run(AccessIntent::SetAccessMode(mode)), Outcome::Done);
    }

    /// Waits for both sources to be held.
    fn wait_for_data(&self) {
        wait_until("the riven data", || {
            let slice = self.rivens();
            slice.export.fetched_unix.is_some() && slice.sheet.fetched_unix.is_some()
        });
    }
}

fn labels(slice: &RivensSlice) -> Vec<String> {
    slice
        .rows
        .iter()
        .map(|owned| owned.weapon_label())
        .collect()
}

// ---- the slice ---------------------------------------------------------------------------

#[test]
fn startup_publishes_an_empty_slice_and_a_backend_without_data_stays_silent() {
    let session = Session::start(FakeBackend::new());
    let slice = session.rivens();
    assert_eq!(*slice, RivensSlice::default());
    assert!(!slice.inventory);
    let health = session.health();
    assert_eq!(health.riven_export.state, HealthState::Idle);
    assert_eq!(health.riven_export.message, "");
    assert_eq!(health.riven_sheet.message, "");
}

#[test]
fn a_full_read_grades_every_owned_riven() {
    let data = fresh_data();
    let mut session = Session::full(&data);
    session.wait_for_data();
    assert_eq!(session.read(account()), Outcome::Done);

    let slice = session.rivens();
    assert!(slice.inventory);
    assert_eq!(
        (slice.total, slice.matching),
        (5, 5),
        "two Bratons, Lex, Skana, one more"
    );
    // Best roll first; the sheet-less pistol is graded on its rolls alone.
    assert_eq!(
        labels(&slice),
        ["Unlisted Pistol", "Braton", "Braton", "Skana", "Lex"]
    );

    let braton = &slice.rows[1];
    assert_eq!(braton.riven.class, RivenClass::Rifle);
    assert_eq!(
        (
            braton.riven.rank,
            braton.riven.rerolls,
            braton.riven.mastery_req
        ),
        (Some(8), 3, 12)
    );
    assert_eq!(braton.rating(), Some(Rating::Excellent));
    let stats = &braton.riven.stats;
    assert_eq!(stats.len(), 3);
    assert!(stats.iter().all(|stat| stat.displayed.is_some()));
    assert!(stats[2].curse && stats[2].displayed.expect("shown").value < 0.0);
    assert_ne!(
        slice.rows[1].key, slice.rows[2].key,
        "identical copies stay distinct"
    );

    let lex = slice
        .rows
        .iter()
        .find(|r| r.weapon_label() == "Lex")
        .expect("Lex");
    let verdict = lex.riven.assessment.verdict().expect("graded");
    assert_eq!(verdict.negative, NegativeFit::Harmful);
    assert_eq!(verdict.rating, Rating::Mixed);

    let unlisted = &slice.rows[0];
    assert_eq!(
        unlisted.riven.assessment,
        Assessment::Ungraded(Ungraded::NotInSheet)
    );
    assert_eq!(unlisted.riven.roll_grade, Grade::S);
    assert!(
        unlisted
            .riven
            .stats
            .iter()
            .all(|stat| stat.displayed.is_some())
    );

    assert_eq!(slice.revealed.len(), 1);
    assert_eq!(slice.revealed[0].riven.challenge.required, 4);
    assert_eq!(slice.unreadable.len(), 1);
    assert_eq!(slice.unreadable[0].error, ParseError::NotJson);
    assert_eq!(slice.unreadable[0].class, Some(RivenClass::Rifle));
    assert_eq!(
        *slice.veiled,
        [
            VeiledCount {
                class: None,
                count: 2
            },
            VeiledCount {
                class: Some(RivenClass::Rifle),
                count: 4
            },
            VeiledCount {
                class: Some(RivenClass::Zaw),
                count: 1
            },
        ],
        "an unknown veiled path is dropped, companion stacks keep their own entry"
    );
    assert_eq!(
        *slice.weapons,
        ["Braton", "Lex", "Skana", "Unlisted Pistol"]
    );
}

#[test]
fn without_the_sheet_or_the_export_the_rolls_still_grade() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW)));
    let mut session = Session::full(&data);
    wait_until("the export", || {
        session.rivens().export.fetched_unix.is_some()
    });
    session.read(account());
    let slice = session.rivens();
    assert_eq!(slice.rows.len(), 5);
    assert!(
        slice
            .rows
            .iter()
            .all(|r| r.riven.assessment == Assessment::Ungraded(Ungraded::NoSheet)),
        "displayed stats stay, the verdict waits for the sheet"
    );
    assert!(slice.rows[0].riven.stats[0].displayed.is_some());

    // No export either: no names and no values, but every roll still has a grade.
    let bare = ScriptedRivenData::new();
    bare.set_clock(NOW);
    let mut session = Session::full(&bare);
    session.read(account());
    let slice = session.rivens();
    assert_eq!(slice.rows.len(), 5);
    assert!(slice.rows.iter().all(|r| r.riven.weapon.name.is_none()));
    assert!(
        slice
            .rows
            .iter()
            .all(|r| r.riven.stats.iter().all(|s| s.displayed.is_none()))
    );
    assert_eq!(slice.rows[0].riven.roll_grade, Grade::S);
    assert!(
        slice
            .rows
            .iter()
            .all(|r| r.riven.assessment == Assessment::Ungraded(Ungraded::NoSheet)),
        "the sheet is missing too"
    );
}

#[test]
fn a_reread_that_changes_nothing_regrades_nothing_and_a_new_riven_does() {
    let data = fresh_data();
    let mut session = Session::full(&data);
    session.wait_for_data();
    session.read(account());
    let before = session.epoch();

    assert_eq!(session.read(account()), Outcome::Done);
    assert_eq!(
        session.epoch(),
        before,
        "identical holdings publish nothing"
    );

    let mut more = account().rows().to_vec();
    more.push(row(
        RivenClass::Pistol,
        fingerprint(LEX, &[(CD, 0.7), (FR, 0.7)], &[]),
    ));
    session.read(RivenHoldings::new(more, account().veiled().clone()));
    assert!(session.epoch() > before);
    assert_eq!(session.rivens().total, 6);
}

// ---- access ------------------------------------------------------------------------------

#[test]
fn a_downgrade_withdraws_the_rivens_before_it_reports_success() {
    for modes in [
        vec![AccessMode::Overlay, AccessMode::Companion],
        vec![AccessMode::Companion],
    ] {
        let data = fresh_data();
        let mut session = Session::full(&data);
        session.wait_for_data();
        session.read(account());
        assert_eq!(session.rivens().total, 5);

        for mode in modes {
            session.set_mode(mode);
            let slice = session.rivens();
            assert!(!slice.inventory);
            assert_eq!((slice.total, slice.matching), (0, 0));
            assert!(slice.rows.is_empty() && slice.revealed.is_empty() && slice.veiled.is_empty());
            assert!(slice.unreadable.is_empty() && slice.weapons.is_empty());
            assert!(slice.export.fetched_unix.is_some(), "the public data stays");
        }

        session.set_mode(AccessMode::Full);
        wait_until("saved rivens after returning to Full", || {
            session.rivens().total == 5
        });
        session.read(account());
        assert_eq!(session.rivens().total, 5);
    }
}

#[test]
fn only_full_access_can_read_rivens() {
    for mode in [AccessMode::Companion, AccessMode::Overlay] {
        let data = fresh_data();
        let data: Arc<dyn runtime::rivens::RivenData> = data;
        let mut session = Session::start(
            FakeBackend::new()
                .with_setup(setup(mode))
                .with_riven_data(data),
        );
        session.fake.set_game_read(read_with(account()));
        let outcome = session.run(CollectionIntent::RefreshInventory);
        assert!(
            matches!(outcome, Outcome::Failed(IntentError::Denied(_))),
            "{mode:?}"
        );
        assert!(!session.rivens().inventory);
        assert_eq!(session.rivens().total, 0);
    }
}

#[test]
fn the_public_data_loads_in_every_mode() {
    for mode in [AccessMode::Companion, AccessMode::Overlay, AccessMode::Full] {
        let data = fresh_data();
        let data: Arc<dyn runtime::rivens::RivenData> = data;
        let session = Session::start(
            FakeBackend::new()
                .with_setup(setup(mode))
                .with_riven_data(data),
        );
        session.wait_for_data();
    }
}

#[test]
fn the_fake_session_does_not_keep_the_real_accounts_rivens() {
    let mut session = session_with_account();
    assert_eq!(session.rivens().total, 5);
    assert_eq!(
        session.run(CollectionIntent::LoadFakeSession),
        Outcome::Done
    );
    let slice = session.rivens();
    assert_eq!(
        (slice.total, slice.revealed.len(), slice.veiled.len()),
        (0, 0, 0)
    );
    assert!(!slice.inventory);
}

// ---- the query ---------------------------------------------------------------------------

fn session_with_account() -> Session {
    let data = fresh_data();
    let mut session = Session::full(&data);
    session.wait_for_data();
    session.read(account());
    session
}

#[test]
fn queries_filter_by_weapon_class_grade_and_rating() {
    let mut session = session_with_account();

    let slice = session.query(RivensQuery {
        weapon: "  BRA ".into(),
        ..RivensQuery::default()
    });
    assert_eq!(labels(&slice), ["Braton", "Braton"]);
    assert_eq!(slice.query.weapon, "BRA", "the query is normalized");
    assert_eq!((slice.total, slice.matching), (5, 2));

    let slice = session.query(RivensQuery {
        class: Some(RivenClass::Pistol),
        ..RivensQuery::default()
    });
    assert_eq!(labels(&slice), ["Unlisted Pistol", "Lex"]);

    let slice = session.query(RivensQuery {
        min_grade: Some(Grade::BPlus),
        ..RivensQuery::default()
    });
    assert!(
        slice
            .rows
            .iter()
            .all(|r| r.riven.roll_grade <= Grade::BPlus)
    );
    assert_eq!(labels(&slice), ["Unlisted Pistol", "Braton", "Braton"]);

    let slice = session.query(RivensQuery {
        min_rating: Some(Rating::Good),
        ..RivensQuery::default()
    });
    assert_eq!(
        labels(&slice),
        ["Braton", "Braton", "Skana"],
        "a verdict-less riven is dropped"
    );

    let slice = session.query(RivensQuery {
        weapon: "no such weapon".into(),
        ..RivensQuery::default()
    });
    assert_eq!((slice.matching, slice.total), (0, 5));
    assert!(slice.rows.is_empty());
    assert_eq!(slice.weapons.len(), 4, "the suggestions ignore the filters");
}

#[test]
fn queries_sort_with_stable_ties() {
    let mut session = session_with_account();
    let sorted = |session: &mut Session, sort| {
        labels(&session.query(RivensQuery {
            sort,
            ..RivensQuery::default()
        }))
    };
    assert_eq!(
        sorted(&mut session, RivensSort::RollGradeAsc),
        ["Lex", "Skana", "Braton", "Braton", "Unlisted Pistol"]
    );
    assert_eq!(
        sorted(&mut session, RivensSort::RatingDesc),
        ["Braton", "Braton", "Skana", "Lex", "Unlisted Pistol"],
        "unjudged rivens come last"
    );
    assert_eq!(
        sorted(&mut session, RivensSort::WeaponAsc),
        ["Braton", "Braton", "Lex", "Skana", "Unlisted Pistol"]
    );
    assert_eq!(sorted(&mut session, RivensSort::RerollsDesc).len(), 5);
    // The same query twice gives the same order, ties included.
    let again = session.query(RivensQuery::default());
    let keys: Vec<_> = again.rows.iter().map(|r| r.key).collect();
    let once_more = session.query(RivensQuery::default());
    assert_eq!(
        keys,
        once_more.rows.iter().map(|r| r.key).collect::<Vec<_>>()
    );
}

#[test]
fn setting_the_query_it_already_has_publishes_nothing() {
    let mut session = session_with_account();
    session.query(RivensQuery::default());
    let epoch = session.epoch();
    session.query(RivensQuery::default());
    assert_eq!(session.epoch(), epoch);
}

// ---- the data policy ---------------------------------------------------------------------

#[test]
fn fresh_caches_are_used_without_a_fetch() {
    let data = fresh_data();
    let session = Session::full(&data);
    session.wait_for_data();
    let slice = session.rivens();
    assert_eq!(slice.export.fetched_unix, Some(NOW - DAY));
    assert!(slice.export.entries > 5 && slice.sheet.entries >= 6);
    assert_eq!((data.export_fetches(), data.sheet_fetches()), (0, 0));
    let health = session.health();
    assert_eq!(health.riven_export.state, HealthState::Ready);
    assert_eq!(health.riven_export.last_success, Some(NOW - DAY));
    assert_eq!(health.riven_sheet.state, HealthState::Ready);
}

#[test]
fn stale_or_missing_data_is_fetched_at_startup_and_replaces_the_cache() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW - DATA_MAX_AGE)));
    data.script_export(Ok(stamped(&export(), NOW)));
    data.script_sheet(Ok(stamped(&sheet(), NOW)));
    let session = Session::full(&data);
    wait_until("both fetches", || {
        let slice = session.rivens();
        slice.export.fetched_unix == Some(NOW) && slice.sheet.fetched_unix == Some(NOW)
    });
    assert_eq!((data.export_fetches(), data.sheet_fetches()), (1, 1));
    let slice = session.rivens();
    assert!(!slice.export.loading && !slice.sheet.loading);
    assert_eq!(slice.export.attempt_unix, Some(NOW));
    assert_eq!(slice.sheet.attempt_unix, Some(NOW));
    assert!(slice.export.refreshed && slice.sheet.refreshed);
    assert_eq!(slice.export.error, None);
}

#[test]
fn a_failed_refresh_keeps_the_held_copy_and_says_so() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW - 30 * DAY)));
    data.set_cached_sheet(Some(stamped(&sheet(), NOW - 30 * DAY)));
    // Nothing is scripted, so both fetches fail.
    let session = Session::full(&data);
    wait_until("the failures", || {
        let slice = session.rivens();
        slice.export.error.is_some() && slice.sheet.error.is_some()
    });
    let slice = session.rivens();
    assert_eq!(
        slice.export.fetched_unix,
        Some(NOW - 30 * DAY),
        "the stale copy stays in use"
    );
    assert_eq!(slice.export.attempt_unix, Some(NOW));
    assert!(!slice.export.refreshing && !slice.export.refreshed);
    let health = session.health();
    assert_eq!(health.riven_export.state, HealthState::Degraded);
    assert_eq!(health.riven_sheet.state, HealthState::Degraded);
    assert_eq!(health.riven_export.last_success, Some(NOW - 30 * DAY));
}

#[test]
fn with_nothing_held_a_failed_fetch_is_a_failed_row() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.script_export(Err(BackendError::Unavailable(
        "the server could not be reached".into(),
    )));
    data.script_sheet(Err(BackendError::Unavailable(
        "the server answered HTTP 429".into(),
    )));
    let session = Session::full(&data);
    wait_until("the failures", || {
        let slice = session.rivens();
        slice.export.error.is_some() && slice.sheet.error.is_some()
    });
    let health = session.health();
    assert_eq!(health.riven_export.state, HealthState::Failed);
    assert!(
        health.riven_sheet.message.contains("HTTP 429"),
        "{}",
        health.riven_sheet.message
    );
    assert_eq!(session.rivens().sheet.fetched_unix, None);
}

#[test]
fn a_refresh_request_joins_running_fetches_and_completes_with_them() {
    let data = fresh_data();
    data.script_export(Ok(stamped(&export(), NOW + 5)));
    data.script_sheet(Ok(stamped(&sheet(), NOW + 5)));
    let mut session = Session::full(&data);
    session.wait_for_data();

    data.hold_fetches(true);
    let first = session.runtime.dispatch(RivensIntent::RefreshData);
    let second = session.runtime.dispatch(RivensIntent::RefreshData);
    wait_until("both fetches to start", || {
        data.export_fetches() == 1 && data.sheet_fetches() == 1
    });
    assert!(session.rivens().export.loading);
    data.hold_fetches(false);
    assert_eq!(session.finish(first), Outcome::Done);
    assert_eq!(session.finish(second), Outcome::Done);
    session.settle();
    assert_eq!(
        (data.export_fetches(), data.sheet_fetches()),
        (1, 1),
        "the requests shared one fetch"
    );
    let slice = session.rivens();
    assert_eq!(slice.export.fetched_unix, Some(NOW + 5));
    assert!(!slice.export.loading);
}

#[test]
fn a_refresh_that_fails_reports_the_failure_and_keeps_the_data() {
    let data = fresh_data();
    let mut session = Session::full(&data);
    session.wait_for_data();
    let outcome = session.run(RivensIntent::RefreshData);
    let Outcome::Failed(IntentError::Backend(BackendError::Unavailable(text))) = outcome else {
        panic!("expected an unavailable failure");
    };
    assert!(text.contains("scripted"), "{text}");
    assert!(session.rivens().export.error.is_some());
    assert_eq!(session.rivens().export.fetched_unix, Some(NOW - DAY));
    // The next success clears it.
    data.script_export(Ok(stamped(&export(), NOW)));
    data.script_sheet(Ok(stamped(&sheet(), NOW)));
    assert_eq!(session.run(RivensIntent::RefreshData), Outcome::Done);
    let slice = session.rivens();
    assert_eq!(
        (slice.export.error.clone(), slice.sheet.error.clone()),
        (None, None)
    );
}

#[test]
fn a_new_sheet_regrades_the_held_rivens() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW)));
    let mut session = Session::full(&data);
    wait_until("the export", || {
        session.rivens().export.fetched_unix.is_some()
    });
    session.read(account());
    assert!(session.rivens().rows.iter().all(|r| r.rating().is_none()));

    data.script_sheet(Ok(stamped(&sheet(), NOW)));
    assert!(session.run(RivensIntent::RefreshData).is_final());
    wait_until("the verdicts", || {
        session.rivens().rows.iter().any(|r| r.rating().is_some())
    });
}

#[test]
fn a_backend_without_data_fails_a_refresh_and_changes_no_health() {
    let mut session = Session::start(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    let outcome = session.run(RivensIntent::RefreshData);
    assert_eq!(
        outcome,
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(
            NO_SOURCE.to_owned().into()
        )))
    );
    assert_eq!(session.health().riven_export.message, "");
}

#[test]
fn refreshing_item_data_refreshes_the_riven_data_too() {
    let data = fresh_data();
    data.script_export(Ok(stamped(&export(), NOW)));
    data.script_sheet(Ok(stamped(&sheet(), NOW)));
    let mut session = Session::full(&data);
    session.wait_for_data();
    assert_eq!((data.export_fetches(), data.sheet_fetches()), (0, 0));
    session.run(CollectionIntent::RefreshItemData);
    wait_until("the riven fetches", || {
        data.export_fetches() == 1 && data.sheet_fetches() == 1
    });
}

#[test]
fn shutdown_does_not_wait_for_a_stuck_fetch() {
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.hold_fetches(true);
    let session = Session::full(&data);
    wait_until("the fetches to start", || {
        data.export_fetches() == 1 && data.sheet_fetches() == 1
    });
    let started = Instant::now();
    session.runtime.shutdown();
    assert!(started.elapsed() < Duration::from_secs(2));
}

// ---- privacy -----------------------------------------------------------------------------

#[test]
fn logs_and_errors_never_carry_fingerprints() {
    capture_logs();
    let data = ScriptedRivenData::new();
    data.set_clock(NOW);
    data.set_cached_export(Some(stamped(&export(), NOW)));
    data.script_sheet(Err(BackendError::Unavailable("down".into())));
    let mut session = Session::full(&data);
    wait_until("the sheet failure", || {
        session.rivens().sheet.error.is_some()
    });
    session.read(account());
    let slice = session.rivens();
    assert_eq!(slice.unreadable.len(), 1);

    let text = logged();
    for secret in [
        "compat",
        "WeaponCritChanceMod",
        "Value",
        "not json",
        "RandomizedKill",
        BRATON,
    ] {
        assert!(!text.contains(secret), "{secret} in the logs: {text}");
    }
    let debug = format!("{:?}", session.runtime.snapshot().slices.collection);
    assert!(!debug.contains("compat"));
}

#[test]
fn panicking_riven_workers_finish_waiters_and_allow_retry() {
    let data = fresh_data();
    data.script_export(Ok(stamped(&export(), NOW)));
    data.script_sheet(Ok(stamped(&sheet(), NOW)));
    let mut session = Session::full(&data);
    session.wait_for_data();
    data.panic_fetches(true);
    assert!(matches!(
        session.run(RivensIntent::RefreshData),
        Outcome::Failed(IntentError::Backend(BackendError::Unavailable(_)))
    ));
    assert!(
        session
            .health()
            .riven_export
            .message
            .contains("failed unexpectedly")
    );
    assert!(!session.rivens().export.loading);
    data.panic_fetches(false);
    assert_eq!(session.run(RivensIntent::RefreshData), Outcome::Done);
}

#[test]
fn inventory_coverage_survives_the_runtime_slice() {
    let data = fresh_data();
    let mut session = Session::full(&data);
    let empty = || RivenHoldings::with_coverage(Vec::new(), Default::default(), true);
    assert_eq!(session.read(empty()), Outcome::Done);
    assert!(session.rivens().inventory_complete);
    assert_eq!(
        session.read(RivenHoldings::new(Vec::new(), Default::default())),
        Outcome::Done
    );
    assert!(!session.rivens().inventory_complete);
    assert_eq!(session.rivens().total, 0);
}

#[test]
fn saved_rivens_survive_game_exit_restart_and_access_changes() {
    let data = fresh_data();
    let mut session = Session::full(&data);
    session.wait_for_data();
    let held = account();
    let complete = RivenHoldings::with_coverage(held.rows().to_vec(), held.veiled().clone(), true);
    assert_eq!(session.read(complete), Outcome::Done);
    let expected = labels(&session.rivens());
    assert_eq!(session.rivens().inventory_saved_at, None);

    wait_until("monitor", || !session.fake.monitor_sinks().is_empty());
    assert!(
        session
            .fake
            .monitor_sinks()
            .last()
            .unwrap()
            .send(runtime::Observation::GameProcess { running: false })
    );
    wait_until("saved inventory after exit", || {
        session.rivens().inventory_saved_at.is_some()
    });
    assert_eq!(labels(&session.rivens()), expected);

    let fake = Arc::clone(&session.fake);
    session.runtime.shutdown();
    drop(session);
    let backends = fake.backends();
    let mut restarted = Session::new(fake, backends);
    wait_until("saved inventory after restart", || {
        restarted.rivens().inventory_saved_at.is_some()
    });
    restarted.wait_for_data();
    assert_eq!(labels(&restarted.rivens()), expected);
    restarted.set_mode(AccessMode::Companion);
    assert!(!restarted.rivens().inventory);
    restarted.set_mode(AccessMode::Full);
    wait_until("saved inventory after Full", || {
        restarted.rivens().inventory_saved_at.is_some()
    });
    assert_eq!(labels(&restarted.rivens()), expected);
}

#[test]
fn partial_read_preserves_a_complete_saved_observation() {
    let mut session = Session::full(&fresh_data());
    let held = account();
    let complete = RivenHoldings::with_coverage(held.rows().to_vec(), held.veiled().clone(), true);
    assert_eq!(session.read(complete), Outcome::Done);
    let partial = RivenHoldings::new(vec![held.rows()[0].clone()], Default::default());
    assert_eq!(session.read(partial), Outcome::Done);
    assert_eq!(session.rivens().total, 1);
    wait_until("monitor", || !session.fake.monitor_sinks().is_empty());
    assert!(
        session
            .fake
            .monitor_sinks()
            .last()
            .unwrap()
            .send(runtime::Observation::GameProcess { running: false })
    );
    wait_until("last complete snapshot", || {
        session.rivens().inventory_saved_at.is_some()
    });
    assert_eq!(session.rivens().total, 5);
}

#[test]
fn normalized_snapshot_keeps_no_original_fingerprint() {
    let fingerprint = fingerprint(BRATON, &[(CC, 0.5)], &[]);
    let held = RivenHoldings::with_coverage(
        vec![row(RivenClass::Rifle, fingerprint.clone())],
        Default::default(),
        true,
    );
    let saved = runtime::rivens::SavedRivens::from_holdings(&held, NOW, 42).unwrap();
    let json = serde_json::to_string(&saved).unwrap();
    assert!(!json.contains(&fingerprint));
    assert!(!json.contains("compat"));
    assert!(!json.contains("UpgradeFingerprint"));
}

#[test]
fn restored_snapshots_reject_invalid_nested_rank_and_stats() {
    let held = RivenHoldings::with_coverage(
        vec![row(
            RivenClass::Rifle,
            fingerprint(BRATON, &[(CC, 0.5)], &[]),
        )],
        Default::default(),
        true,
    );
    let saved = runtime::rivens::SavedRivens::from_holdings(&held, NOW, 42).unwrap();
    let value = serde_json::to_value(saved).unwrap();
    let mut bad_rank = value.clone();
    bad_rank["rows"][0]["parsed"]["Ok"]["Unveiled"]["rank"] = 9.into();
    let bad_rank: runtime::rivens::SavedRivens = serde_json::from_value(bad_rank).unwrap();
    assert!(!bad_rank.is_valid());
    let mut bad_stats = value;
    bad_stats["rows"][0]["parsed"]["Ok"]["Unveiled"]["buffs"] = serde_json::json!([]);
    let bad_stats: runtime::rivens::SavedRivens = serde_json::from_value(bad_stats).unwrap();
    assert!(!bad_stats.is_valid());
}
