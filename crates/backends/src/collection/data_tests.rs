use super::*;
use local_store::{HistoryChanges, import_backup_files};
use runtime::data::{HistoryFile, TradeKind};
use std::path::PathBuf;

const AT: u64 = 1_700_000_000;

struct Profile {
    // Closed before its directory goes away.
    inventory: LiveInventory,
    database: PathBuf,
    directory: tempfile::TempDir,
}

fn items(directory: &Path) -> LiveItemData {
    LiveItemData::offline(directory.join("catalog"), directory.join("prices"))
}

fn profile() -> Profile {
    let directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let database = directory.path().join("voidview.sqlite3");
    Profile {
        inventory: LiveInventory::open(&database, items(directory.path())).unwrap(),
        database,
        directory,
    }
}

impl Profile {
    fn data(&self) -> DataSlice {
        load_data(&self.inventory).unwrap()
    }

    fn import(&self, file: &HistoryFile) -> ImportReport {
        import_history(&self.inventory, file.clone().into_history()).unwrap()
    }

    fn has_backup(&self) -> bool {
        import_backup_files(&self.database)[0].exists()
    }

    /// Rows as 0.4.13 left them.
    fn insert_old_rows(&self, trades: &[(&str, &Trade)], relics: &[(&str, u64)]) {
        let row = |key: &str, body| local_store::EventChange {
            replaces: None,
            key: key.into(),
            body,
        };
        let changes = HistoryChanges {
            trades: trades
                .iter()
                .map(|(key, trade)| row(key, serde_json::to_vec(trade).unwrap()))
                .collect(),
            relics: relics
                .iter()
                .map(|(key, at)| row(key, at.to_string().into()))
                .collect(),
            ..Default::default()
        };
        self.inventory
            .store
            .call(|store| store.update_history(|_| Ok((changes, ()))))
            .unwrap()
            .unwrap();
    }

    fn save_snapshot(&self, at: i64, revision: u64) {
        let (snapshot, facts) = warframe_acquisition::InventoryJsonDecoder::default()
            .decode_with_facts(br#"{"LastInventorySync":{},"RegularCredits":77,"MiscItems":[{"ItemType":"/Lotus/Types/Items/MiscItems/PrimeBucks","ItemCount":12}]}"#)
            .unwrap();
        let meta = SnapshotMeta::new(
            SnapshotInstant::from_unix_seconds(at).unwrap(),
            "build".into(),
            "test".into(),
        )
        .unwrap();
        save_accepted_inventory(&self.inventory, snapshot, meta, Some(facts), revision).unwrap();
    }
}

fn logged(uptime_ms: u64, partner: Option<&str>) -> Trade {
    Trade {
        id: format!("trade:{}:{uptime_ms}", AT - 1000),
        at: AT + uptime_ms,
        kind: TradeKind::Sale,
        item: "Precision Intensify".into(),
        quantity: 1,
        platinum: 25,
        partner: partner.map(str::to_owned),
        source: "EE.log".into(),
        category: "Mod".into(),
    }
}

fn manual() -> Trade {
    Trade {
        id: String::new(),
        source: "manual".into(),
        ..logged(5, Some("Ana"))
    }
}

fn opening(uptime_ms: u64) -> RelicOpening {
    RelicOpening {
        id: format!("relic:{}:{uptime_ms}", AT - 1000),
        at: AT + uptime_ms,
    }
}

fn sorted(mut data: DataSlice) -> (Vec<Trade>, Vec<RelicOpening>, Vec<BalanceSample>) {
    data.trades.sort_by(|a, b| a.id.cmp(&b.id));
    data.relics.sort_by(|a, b| a.id.cmp(&b.id));
    data.balances.sort();
    (data.trades, data.relics, data.balances)
}

#[test]
fn two_profiles_exchange_files_until_both_hold_everything() {
    let (a, b) = (profile(), profile());
    for (profile, n) in [(&a, 1), (&b, 2)] {
        assert!(record_data_trade(&profile.inventory, logged(n, Some("Ana"))).unwrap());
        assert!(!record_data_trade(&profile.inventory, logged(n, Some("Ana"))).unwrap());
        assert!(record_data_trade(&profile.inventory, manual()).unwrap());
        assert!(record_data_relic(&profile.inventory, opening(n)).unwrap());
        assert!(!record_data_relic(&profile.inventory, opening(n)).unwrap());
        profile.save_snapshot(AT as i64 + n as i64, 1);
    }
    assert!(record_data_trade(&a.inventory, manual()).unwrap());

    let initial_ids: std::collections::BTreeSet<_> = a
        .data()
        .trades
        .into_iter()
        .chain(b.data().trades)
        .map(|trade| trade.id)
        .collect();
    assert_eq!(initial_ids.len(), 5);
    let file = |profile: &Profile| {
        let json = HistoryFile::from_slice(&profile.data(), true).to_json();
        HistoryFile::parse(&json.unwrap()).unwrap()
    };
    let report = b.import(&file(&a));
    assert_eq!((report.trades.added, report.relics.added), (3, 1));
    assert_eq!(report.balances.added, 1);
    a.import(&file(&b));
    assert!(sorted(a.data()) == sorted(b.data()));
    let final_ids: std::collections::BTreeSet<_> =
        a.data().trades.into_iter().map(|trade| trade.id).collect();
    assert_eq!(final_ids, initial_ids);
    assert_eq!(a.data().trades.len(), 5);
    assert_eq!(a.data().balances.len(), 2);
    assert!(!b.import(&file(&a)).changed());
    assert!(!a.import(&file(&b)).changed());

    // The snapshot after an import is newer than anything the import wrote.
    b.save_snapshot(AT as i64 + 50, 2);
    assert_eq!(b.data().balances.len(), 3);
}

#[test]
fn only_an_import_that_changes_something_makes_a_backup() {
    let profile = profile();
    record_data_relic(&profile.inventory, opening(1)).unwrap();
    let file = HistoryFile::from_slice(&profile.data(), true);
    assert!(!profile.import(&file).changed());
    assert!(!profile.has_backup());

    let old = format!(r#"{{"trades":[],"relics":[{AT}],"balances":[]}}"#);
    let old = HistoryFile::parse(&old).unwrap();
    assert_eq!(profile.import(&old).relics.added, 1);
    let [backup, _] = import_backup_files(&profile.database);
    let restored = profile.directory.path().join("restored.sqlite3");
    std::fs::copy(backup, &restored).unwrap();
    let restored = LiveInventory::open(&restored, items(profile.directory.path())).unwrap();
    assert!(load_data(&restored).unwrap().relics == [opening(1)]);
}

#[test]
fn a_failed_backup_stops_the_import() {
    let profile = profile();
    std::fs::create_dir(&import_backup_files(&profile.database)[0]).unwrap();
    let history = History {
        relics: vec![opening(1)],
        ..Default::default()
    };
    assert!(import_history(&profile.inventory, history).is_err());
    assert!(profile.data().relics.is_empty());
}

#[test]
fn identical_manual_trades_are_removed_one_at_a_time_and_logged_ones_never() {
    let profile = profile();
    record_data_trade(&profile.inventory, manual()).unwrap();
    record_data_trade(&profile.inventory, manual()).unwrap();
    record_data_trade(&profile.inventory, logged(1, None)).unwrap();
    let remove = |id: &str| remove_manual_trade(&profile.inventory, id.into()).unwrap();
    let ids: Vec<_> = profile
        .data()
        .trades
        .into_iter()
        .filter(Trade::is_manual)
        .map(|trade| trade.id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert!(remove(&ids[0]));
    assert!(!remove(&ids[0]));
    assert!(!remove(&logged(1, None).id));
    let left: Vec<_> = profile.data().trades.into_iter().map(|t| t.id).collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&ids[1]));
}

#[test]
fn saved_legacy_history_ids_are_stable_without_modifying_the_source() {
    let profile = profile();
    let entered = manual();
    let old = format!("manual:{}", serde_json::to_string(&entered).unwrap());
    profile.insert_old_rows(&[(&old, &entered)], &[]);
    let original = std::fs::read(&profile.database).unwrap();
    let restore = || {
        let store = SqliteStore::readonly_copy(&profile.database).unwrap();
        let mut saved = LiveInventory::with_store(store, items(profile.directory.path())).unwrap();
        saved.saved_copy = Some(ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &[7; 32]));
        load_data(&saved).unwrap().trades
    };
    let first = restore();
    assert_eq!(first, restore());
    assert_eq!(first.len(), 1);
    assert!(!first[0].id.contains("Ana"));
    assert_eq!(std::fs::read(&profile.database).unwrap(), original);
}

#[test]
fn legacy_exports_from_distinct_installations_do_not_collide() {
    let one = profile();
    let two = profile();
    let first_trade = manual();
    let mut second_trade = manual();
    second_trade.item = "Another fixture".into();
    let old_one = format!("manual:{}", serde_json::to_string(&first_trade).unwrap());
    let old_two = format!("manual:{}", serde_json::to_string(&second_trade).unwrap());
    one.insert_old_rows(&[(&old_one, &first_trade)], &[]);
    two.insert_old_rows(&[(&old_two, &second_trade)], &[]);

    let read = |profile: &Profile| {
        let lease = crate::storage_lease::exclusive(profile.directory.path()).unwrap();
        let backend = LiveInventory::managed(
            profile.directory.path(),
            items(profile.directory.path()),
            vec![lease],
        )
        .unwrap();
        backend
            .open_saved_profile(0)
            .unwrap()
            .0
            .load_data()
            .unwrap()
    };
    let first = read(&one);
    let second = read(&two);
    assert_eq!(first.trades, read(&one).trades);
    assert_ne!(first.trades[0].id, second.trades[0].id);
    assert!(!first.trades[0].id.contains("Ana"));
    let target = profile();
    for slice in [&first, &second] {
        let json = HistoryFile::from_slice(slice, true).to_json().unwrap();
        let file = HistoryFile::parse(&json).unwrap();
        import_history(&target.inventory, file.into_history()).unwrap();
    }
    let trades = target.data().trades;
    assert_eq!(trades.len(), 2);
    assert!(trades.iter().any(|trade| trade.item == first_trade.item));
    assert!(trades.iter().any(|trade| trade.item == second_trade.item));
}

#[test]
fn replacing_legacy_source_in_same_installation_keeps_distinct_stable_ids() {
    let one = profile();
    let two = profile();
    let first = manual();
    let mut second = manual();
    second.item = "Other fixture".into();
    let key_one = format!("manual:{}", serde_json::to_string(&first).unwrap());
    let key_two = format!("manual:{}", serde_json::to_string(&second).unwrap());
    one.insert_old_rows(&[(&key_one, &first)], &[]);
    two.insert_old_rows(&[(&key_two, &second)], &[]);
    let restore = |profile: &Profile| {
        let store = SqliteStore::readonly_copy(&profile.database).unwrap();
        let mut saved = LiveInventory::with_store(store, items(profile.directory.path())).unwrap();
        saved.saved_copy = Some(ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &[7; 32]));
        load_data(&saved).unwrap()
    };
    let first_read = restore(&one);
    let second_read = restore(&two);
    assert_eq!(first_read.trades, restore(&one).trades);
    assert_eq!(second_read.trades, restore(&two).trades);
    assert_ne!(first_read.trades[0].id, second_read.trades[0].id);
    let destination = profile();
    for slice in [&first_read, &second_read] {
        let json = HistoryFile::from_slice(slice, true).to_json().unwrap();
        import_history(
            &destination.inventory,
            HistoryFile::parse(&json).unwrap().into_history(),
        )
        .unwrap();
    }
    assert_eq!(destination.data().trades.len(), 2);
}

#[test]
fn old_keys_get_permanent_ids_and_give_way_to_the_real_event() {
    let profile = profile();
    let mut anonymous = logged(1, None);
    anonymous.id.clear();
    let entered = manual();
    let old_key =
        |prefix: &str, trade| format!("{prefix}{}", serde_json::to_string(trade).unwrap());
    profile.insert_old_rows(
        &[
            (&old_key("import:0:", &anonymous), &anonymous),
            (&old_key("manual:", &entered), &entered),
        ],
        &[(&format!("import-relic:{}:0", AT + 1), AT + 1)],
    );
    let first = sorted(profile.data());
    assert!(first == sorted(profile.data()), "ids are given once");
    assert!(first.0.iter().all(|trade| !trade.id.contains("Ana")));
    let manual_id = first.0.iter().find(|t| t.is_manual()).unwrap().id.clone();

    // One arrives in a file and the other from the log.
    let history = History {
        trades: vec![logged(1, Some("Ben"))],
        ..Default::default()
    };
    let report = import_history(&profile.inventory, history).unwrap();
    assert_eq!((report.trades.added, report.trades.updated), (0, 1));
    assert!(record_data_relic(&profile.inventory, opening(1)).unwrap());
    let (trades, relics, _) = sorted(profile.data());
    assert!(relics == [opening(1)]);
    assert_eq!(trades.len(), 2);
    assert!(trades.contains(&logged(1, Some("Ben"))));
    assert!(remove_manual_trade(&profile.inventory, manual_id).unwrap());
}

#[test]
fn preview_plans_against_current_history_without_writing_or_backup() {
    let profile = profile();
    let file = HistoryFile::from_slice(
        &DataSlice {
            trades: vec![logged(100, None)],
            ..Default::default()
        },
        true,
    );
    let path = profile.directory.path().join("preview.json");
    std::fs::write(&path, file.to_json().unwrap()).unwrap();
    let (selected, preview) = preview_history(&profile.inventory, path).unwrap();
    assert_eq!(preview.trades.added, 1);
    assert!(profile.data().trades.is_empty());
    assert!(!profile.has_backup());
    let result = profile.import(&selected);
    assert_eq!(result.trades.added, 1);
    assert_eq!(profile.data().trades.len(), 1);
}
