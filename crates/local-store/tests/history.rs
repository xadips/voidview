use local_store::{
    BalanceChange, EventChange, HISTORY_LIMIT, HistoryChanges, SnapshotMeta, SqliteStore,
    StoreError, StoredHistory, import_backup_files,
};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use warframe_domain::InventorySnapshot;

fn event(key: impl Into<String>, body: impl Into<Vec<u8>>) -> EventChange {
    EventChange {
        replaces: None,
        key: key.into(),
        body: body.into(),
    }
}

fn sample(at: u64) -> BalanceChange {
    BalanceChange {
        revision: None,
        body: format!(r#"{{"at":{at}}}"#).into(),
    }
}

fn write(store: &mut SqliteStore, changes: HistoryChanges) -> Result<(), StoreError> {
    store.update_history(|_| Ok((changes, ())))
}

fn import(store: &mut SqliteStore, changes: HistoryChanges) -> Result<(), StoreError> {
    store.update_history_with_backup(|_| Ok((changes, ())))
}

fn snapshot(store: &mut SqliteStore, revision: u64, body: &[u8]) {
    let meta = SnapshotMeta::fake("build").unwrap();
    store
        .replace_collection_with_history_ordered(
            &InventorySnapshot::coherent(Vec::new()).unwrap(),
            &meta,
            None,
            revision,
            Some(body),
        )
        .unwrap();
}

/// Every row as (key or revision, body), in the order the store returns them.
fn rows(history: StoredHistory) -> [Vec<(String, String)>; 3] {
    let text = |body| String::from_utf8(body).unwrap();
    let events = |rows: Vec<local_store::StoredEvent>| {
        rows.into_iter()
            .map(|row| (row.key, text(row.body)))
            .collect::<Vec<_>>()
    };
    [
        events(history.trades),
        events(history.relics),
        history
            .balances
            .into_iter()
            .map(|row| (row.revision.to_string(), text(row.body)))
            .collect(),
    ]
}

fn database() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite3");
    (directory, path)
}

fn backups_exist(path: &Path) -> [bool; 2] {
    import_backup_files(path).map(|file| file.exists())
}

#[test]
fn history_keeps_unreadable_bodies_and_removes_only_the_named_manual_trade() {
    let (_directory, path) = database();
    {
        let mut store = SqliteStore::open(&path).unwrap();
        assert!(
            rows(store.load_history().unwrap())
                .iter()
                .all(Vec::is_empty)
        );
        assert!(!store.remove_manual_trade("manual:one").unwrap());
        snapshot(&mut store, 2, b"new");
        snapshot(&mut store, 1, b"stale");
        let trades = ["manual:one", "manual:two", "confirmed:one"];
        write(
            &mut store,
            HistoryChanges {
                trades: trades.map(|key| event(key, "trade")).into(),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let mut store = SqliteStore::open(&path).unwrap();
    assert!(!store.remove_manual_trade("confirmed:one").unwrap());
    assert!(store.remove_manual_trade("manual:one").unwrap());
    let [trades, _, balances] = rows(store.load_history().unwrap());
    let keys: Vec<_> = trades.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["confirmed:one", "manual:two"]);
    assert_eq!(balances, [("2".into(), "new".into())]);
}

#[test]
fn a_replaced_event_gets_its_new_key_and_body_in_place() {
    let mut store = SqliteStore::in_memory().unwrap();
    let add = HistoryChanges {
        relics: vec![event("old", "5"), event("other", "6")],
        ..Default::default()
    };
    write(&mut store, add).unwrap();
    let replace = |replaces: &str| HistoryChanges {
        relics: vec![EventChange {
            replaces: Some(replaces.into()),
            ..event("new", "7")
        }],
        ..Default::default()
    };
    write(&mut store, replace("old")).unwrap();
    let expected = [("other".into(), "6".into()), ("new".into(), "7".into())];
    assert_eq!(rows(store.load_history().unwrap())[1], expected);
    assert!(write(&mut store, replace("missing")).is_err());
    assert_eq!(rows(store.load_history().unwrap())[1], expected);
}

#[test]
fn the_limit_keeps_the_newest_by_event_time_whatever_was_written_last() {
    let limit = HISTORY_LIMIT as u64;
    let mut store = SqliteStore::in_memory().unwrap();
    let full = HistoryChanges {
        trades: (0..limit)
            .map(|n| event(format!("t{n}"), format!(r#"{{"at":{}}}"#, 1000 + n)))
            .collect(),
        relics: (0..limit)
            .map(|n| event(format!("r{n}"), (1000 + n).to_string()))
            .collect(),
        balances: (0..limit).map(|n| sample(1000 + n)).collect(),
    };
    write(&mut store, full).unwrap();
    let before = rows(store.load_history().unwrap());
    assert!(before.iter().all(|rows| rows.len() == HISTORY_LIMIT));
    let old = HistoryChanges {
        trades: vec![event("old", r#"{"at":1}"#), event("unreadable", "?")],
        relics: vec![event("old", "1"), event("unreadable", "?")],
        balances: vec![sample(1)],
    };
    write(&mut store, old).unwrap();
    assert!(rows(store.load_history().unwrap()) == before);

    let new = HistoryChanges {
        trades: vec![event("new", r#"{"at":1500000}"#)],
        relics: vec![event("new", "1500000")],
        balances: vec![],
    };
    write(&mut store, new).unwrap();
    snapshot(&mut store, 1, br#"{"at":1500000}"#);
    let after = rows(store.load_history().unwrap());
    for (before, after) in before.iter().zip(&after) {
        assert!(after[..HISTORY_LIMIT - 1] == before[1..]);
        assert!(after[HISTORY_LIMIT - 1].1.contains("1500000"));
    }
}

#[test]
fn a_snapshot_is_still_accepted_after_samples_were_added() {
    let mut store = SqliteStore::in_memory().unwrap();
    snapshot(&mut store, 1, br#"{"at":10}"#);
    for at in [30, 20] {
        let balances = vec![sample(at)];
        let changes = HistoryChanges {
            balances,
            ..Default::default()
        };
        write(&mut store, changes).unwrap();
    }
    snapshot(&mut store, 2, br#"{"at":40}"#);
    let times = rows(store.load_history().unwrap())[2]
        .iter()
        .map(|(_, body)| body.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        times,
        [10, 20, 30, 40].map(|at| format!(r#"{{"at":{at}}}"#))
    );
}

#[test]
fn a_failure_after_the_events_were_written_leaves_everything_unchanged() {
    let (_directory, path) = database();
    let mut store = SqliteStore::open(&path).unwrap();
    let changes = |key: &str, at| HistoryChanges {
        trades: vec![event(key, r#"{"at":1}"#)],
        relics: vec![event(key, "1")],
        balances: vec![sample(at)],
    };
    write(&mut store, changes("first", 1)).unwrap();
    let before = rows(store.load_history().unwrap());
    let other = Connection::open(&path).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON data_balances \
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .unwrap();
    assert!(import(&mut store, changes("second", 2)).is_err());
    assert!(rows(store.load_history().unwrap()) == before);
    other.execute_batch("DROP TRIGGER refuse").unwrap();
    import(&mut store, changes("second", 2)).unwrap();
    assert_eq!(rows(store.load_history().unwrap())[2].len(), 2);
}

#[test]
fn an_abandoned_plan_changes_nothing() {
    let (_directory, path) = database();
    let mut store = SqliteStore::open(&path).unwrap();
    let result = store.update_history_with_backup(|_| {
        Err::<(HistoryChanges, ()), _>(StoreError::Rejected("fixture"))
    });
    assert!(matches!(result, Err(StoreError::Rejected("fixture"))));
    let oversized = HistoryChanges {
        relics: vec![event("k".repeat(5000), "1")],
        ..Default::default()
    };
    assert!(import(&mut store, oversized).is_err());
    assert_eq!(backups_exist(&path), [false, false]);
    assert!(
        rows(store.load_history().unwrap())
            .iter()
            .all(Vec::is_empty)
    );
}

#[test]
fn an_import_that_changes_something_keeps_one_restorable_copy_of_the_state_before_it() {
    let (_directory, path) = database();
    let [backup, temporary] = import_backup_files(&path);
    let mut store = SqliteStore::open(&path).unwrap();
    let relic = |key: &str| HistoryChanges {
        relics: vec![event(key, "1")],
        ..Default::default()
    };
    write(&mut store, relic("a")).unwrap();
    import(&mut store, HistoryChanges::default()).unwrap();
    assert_eq!(backups_exist(&path), [false, false]);

    let keys = |path: &Path| {
        let [_, relics, _] = rows(SqliteStore::open(path).unwrap().load_history().unwrap());
        relics.into_iter().map(|(key, _)| key).collect::<Vec<_>>()
    };
    let restored = path.with_file_name("restored.sqlite3");
    import(&mut store, relic("b")).unwrap();
    std::fs::copy(&backup, &restored).unwrap();
    assert_eq!(keys(&restored), ["a"]);
    // A leftover from a crash is replaced, as is the previous backup.
    std::fs::write(&temporary, "leftover").unwrap();
    import(&mut store, relic("c")).unwrap();
    std::fs::copy(&backup, &restored).unwrap();
    assert_eq!(keys(&restored), ["a", "b"]);
    assert_eq!(keys(&path), ["a", "b", "c"]);
    assert_eq!(backups_exist(&path), [true, false]);
}

#[test]
fn an_import_without_a_backup_is_not_made() {
    let (_directory, path) = database();
    let mut store = SqliteStore::open(&path).unwrap();
    // A directory in its place cannot be renamed over.
    let [backup, _] = import_backup_files(&path);
    std::fs::create_dir(&backup).unwrap();
    std::fs::write(backup.join("file"), "").unwrap();
    let changes = HistoryChanges {
        relics: vec![event("a", "1")],
        ..Default::default()
    };
    assert!(matches!(
        import(&mut store, changes),
        Err(StoreError::Backup(_))
    ));
    assert!(
        rows(store.load_history().unwrap())
            .iter()
            .all(Vec::is_empty)
    );
    assert_eq!(backups_exist(&path), [true, false]);
}
