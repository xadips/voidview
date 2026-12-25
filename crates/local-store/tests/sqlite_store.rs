use local_store::{SnapshotMeta, SqliteStore};
use warframe_domain::{CatalogItem, Category, InventoryEntry, InventorySnapshot, ItemId};

fn entry(
    id: &str,
    name: &str,
    category: Category,
    quantity: u32,
    mastered: bool,
) -> InventoryEntry {
    InventoryEntry::new(
        CatalogItem::new(ItemId::new(id).unwrap(), name, category).unwrap(),
        quantity,
    )
    .with_mastered(mastered)
}

fn snapshot(entries: Vec<InventoryEntry>) -> InventorySnapshot {
    InventorySnapshot::coherent(entries).unwrap()
}

#[test]
fn authoritative_replacement_removes_absent_items_and_appends_audit_rows() {
    let mut store = SqliteStore::in_memory().unwrap();
    store
        .replace_collection(
            &snapshot(vec![
                entry("paris", "Paris", Category::Weapon, 3, true),
                entry("lex", "Lex", Category::Weapon, 2, false),
            ]),
            &SnapshotMeta::fake("build-1").unwrap(),
        )
        .unwrap();
    store
        .replace_collection(
            &snapshot(vec![entry("paris", "Paris", Category::Weapon, 1, true)]),
            &SnapshotMeta::fake("build-2").unwrap(),
        )
        .unwrap();

    let collection = store.load_collection().unwrap();
    assert_eq!(collection.quantity(&ItemId::new("paris").unwrap()), 1);
    assert_eq!(collection.quantity(&ItemId::new("lex").unwrap()), 0);
    assert_eq!(collection.entries().count(), 1);
    assert_eq!(store.audit_count().unwrap(), 2);
}

#[test]
fn all_categories_mastery_and_zero_quantity_round_trip() {
    let fixtures = [
        ("excalibur", "Excalibur", Category::Frame),
        ("paris", "Paris", Category::Weapon),
        ("carrier", "Carrier", Category::Companion),
        ("lex_prime_barrel", "Lex Prime Barrel", Category::PrimePart),
        ("lith_a1", "Lith A1", Category::Relic),
        ("argon", "Argon Crystal", Category::Resource),
        ("lex_blueprint", "Lex Blueprint", Category::Blueprint),
        ("bad_baby", "Bad Baby", Category::Vehicle),
    ];
    let snapshot = snapshot(
        fixtures
            .into_iter()
            .enumerate()
            .map(|(index, (id, name, category))| {
                entry(
                    id,
                    name,
                    category,
                    u32::try_from(index).unwrap(),
                    index != 1,
                )
            })
            .collect(),
    );
    let mut store = SqliteStore::in_memory().unwrap();
    store
        .replace_collection(&snapshot, &SnapshotMeta::fake("build").unwrap())
        .unwrap();

    let collection = store.load_collection().unwrap();
    assert_eq!(collection.entries().count(), fixtures.len());
    for (index, (id, _, category)) in fixtures.into_iter().enumerate() {
        let loaded = collection
            .entries()
            .find(|entry| entry.item.id == ItemId::new(id).unwrap())
            .unwrap();
        assert_eq!(loaded.item.category, category);
        assert_eq!(loaded.quantity, u32::try_from(index).unwrap());
        assert_eq!(loaded.mastered, index != 1);
    }
}

#[test]
fn file_backed_store_persists_across_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("inventory.sqlite3");
    {
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .replace_collection(
                &snapshot(vec![entry("lex", "Lex", Category::Weapon, 4, false)]),
                &SnapshotMeta::fake("build").unwrap(),
            )
            .unwrap();
    }

    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(
        store
            .load_collection()
            .unwrap()
            .quantity(&ItemId::new("lex").unwrap()),
        4
    );
    assert_eq!(store.audit_count().unwrap(), 1);
}

#[cfg(unix)]
#[test]
fn non_utf8_database_path_is_not_mistaken_for_memory() {
    use std::os::unix::ffi::OsStringExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join(std::ffi::OsString::from_vec(b"inventory-\xff.db".to_vec()));
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.database_path(), Some(path.as_path()));
    assert_eq!(SqliteStore::in_memory().unwrap().database_path(), None);
}

#[test]
fn saved_account_facts_follow_collection_replacement_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inventory.sqlite3");
    let meta = SnapshotMeta::fake("build").unwrap();
    let rows = snapshot(vec![entry("lex", "Lex", Category::Weapon, 4, false)]);
    {
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .replace_collection_with_facts(&rows, &meta, Some(b"normalized fixture"))
            .unwrap();
    }
    let mut store = SqliteStore::open(&path).unwrap();
    let (audit_id, bytes) = store.load_collection_facts().unwrap().unwrap();
    assert_eq!(
        Some(audit_id),
        store.load_collection_with_audit().unwrap().2
    );
    assert_eq!(bytes, b"normalized fixture");
    store.replace_collection(&rows, &meta).unwrap();
    assert!(store.load_collection_facts().unwrap().is_none());
}

#[test]
fn corrupt_riven_snapshot_does_not_block_a_partial_replacement() {
    let mut store = SqliteStore::in_memory().unwrap();
    store.save_rivens(100, true, b"corrupt").unwrap();
    store
        .save_rivens_validated(1, false, b"partial", |body| body != b"corrupt")
        .unwrap();
    assert_eq!(
        store.load_rivens().unwrap().as_deref(),
        Some(b"partial".as_slice())
    );
}

#[test]
fn account_audit_identity_distinguishes_same_second_and_rejects_older_writes() {
    let mut store = SqliteStore::in_memory().unwrap();
    let meta = SnapshotMeta::fake("same-second").unwrap();
    let old = snapshot(vec![entry("old", "Old", Category::Weapon, 1, false)]);
    let new = snapshot(vec![entry("new", "New", Category::Weapon, 2, false)]);
    store
        .replace_collection_with_facts_ordered(&old, &meta, Some(b"old facts"), 10)
        .unwrap();
    let old_id = store.load_collection_with_audit().unwrap().2.unwrap();
    store
        .replace_collection_with_facts_ordered(&new, &meta, Some(b"new facts"), 20)
        .unwrap();
    let (new_id, new_facts) = store.load_collection_facts().unwrap().unwrap();
    assert_ne!(old_id, new_id);
    assert_eq!(new_facts, b"new facts");
    store
        .replace_collection_with_facts_ordered(&old, &meta, Some(b"old facts"), 10)
        .unwrap();
    assert_eq!(store.load_collection_facts().unwrap().unwrap().0, new_id);
    assert_eq!(
        store
            .load_collection()
            .unwrap()
            .quantity(&ItemId::new("new").unwrap()),
        2
    );
}

#[test]
fn extended_facts_follow_the_audit_across_rollback_and_stale_writes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("inventory.sqlite3");
    let mut store = SqliteStore::open(&path).unwrap();
    let meta = SnapshotMeta::fake("same-second").unwrap();
    let rows = snapshot(vec![entry("lex", "Lex", Category::Weapon, 4, false)]);
    store
        .replace_collection_with_extra_facts_ordered(
            &rows,
            &meta,
            Some((b"legacy", Some(b"extended"), Some(b"extra"))),
            10,
        )
        .unwrap();
    let (id, legacy) = store.load_collection_facts().unwrap().unwrap();
    assert_eq!(legacy, b"legacy");
    assert_eq!(
        store.load_collection_extended_facts().unwrap(),
        Some((id, b"extended".to_vec()))
    );
    store
        .replace_collection_with_extra_facts_ordered(
            &rows,
            &meta,
            Some((b"stale", Some(b"stale extension"), None)),
            9,
        )
        .unwrap();
    assert_eq!(
        store.load_collection_extended_facts().unwrap(),
        Some((id, b"extended".to_vec()))
    );
    assert_eq!(
        store.load_collection_facts_with_extra().unwrap().unwrap().3,
        Some(b"extra".to_vec())
    );
    let malformed_client = rusqlite::Connection::open(&path).unwrap();
    malformed_client
        .execute(
            "UPDATE collection_facts_extended SET extra='malformed' WHERE id=1",
            [],
        )
        .unwrap();
    assert_eq!(
        store.load_collection_facts_with_extra().unwrap(),
        Some((id, b"legacy".to_vec(), Some(b"extended".to_vec()), None))
    );
    // Simulate the released app updating the old table and audit while leaving the new table.
    let mut old_client = rusqlite::Connection::open(&path).unwrap();
    let transaction = old_client.transaction().unwrap();
    transaction.execute(
        "INSERT INTO snapshot_audit (observed_at, game_build, source, item_count) VALUES ('1785492000', 'old', 'old', 1)",
        [],
    ).unwrap();
    let old_audit = transaction.last_insert_rowid();
    transaction
        .execute(
            "UPDATE collection_facts SET audit_id=?1, body=?2 WHERE id=1",
            rusqlite::params![old_audit, b"old app refresh".as_slice()],
        )
        .unwrap();
    transaction.commit().unwrap();
    let (old_id, base) = store.load_collection_facts().unwrap().unwrap();
    assert_ne!(old_id, id);
    assert_eq!(base, b"old app refresh");
    assert!(store.load_collection_extended_facts().unwrap().is_none());
    assert!(
        store
            .load_collection_facts_with_extra()
            .unwrap()
            .unwrap()
            .3
            .is_none()
    );
    store
        .replace_collection_with_extra_facts_ordered(
            &rows,
            &meta,
            Some((b"new legacy", Some(b"new extended"), None)),
            11,
        )
        .unwrap();
    assert!(
        store
            .load_collection_facts_with_extra()
            .unwrap()
            .unwrap()
            .3
            .is_none()
    );
    let (new_id, base) = store.load_collection_facts().unwrap().unwrap();
    assert_ne!(new_id, old_id);
    assert_eq!(base, b"new legacy");
    assert_eq!(
        store.load_collection_extended_facts().unwrap(),
        Some((new_id, b"new extended".to_vec()))
    );
    store
        .replace_collection_with_extra_facts_ordered(
            &rows,
            &meta,
            Some((b"legacy only", None, None)),
            12,
        )
        .unwrap();
    assert!(store.load_collection_extended_facts().unwrap().is_none());
    assert_eq!(
        store.load_collection_facts().unwrap().unwrap().1,
        b"legacy only"
    );
}

#[test]
fn snapshot_metadata_rejects_blank_fields() {
    let observed_at = local_store::SnapshotInstant::from_unix_seconds(1_785_492_000).unwrap();
    assert!(SnapshotMeta::new(observed_at, "\t".into(), "test".into()).is_err());
    assert!(SnapshotMeta::new(observed_at, "build".into(), "\n".into()).is_err());
    assert!(local_store::SnapshotInstant::parse_rfc_3339(" ").is_err());
    assert!(SnapshotMeta::fake("  ").is_err());
}

#[test]
fn snapshot_instant_rejects_millisecond_scale_values() {
    // A caller that forgets to divide by 1000 must fail loudly instead of persisting a
    // year-55000 instant that silently outranks every real snapshot.
    assert!(local_store::SnapshotInstant::from_unix_seconds(1_785_492_000_000).is_err());
    assert!(local_store::SnapshotInstant::from_unix_seconds(1_785_492_000).is_ok());
    // The fake-metadata epoch is the oldest instant any fixture names and stays accepted.
    assert!(local_store::SnapshotInstant::parse_rfc_3339("2000-01-01T00:00:00Z").is_ok());
    assert!(local_store::SnapshotInstant::parse_rfc_3339("1999-12-31T23:59:59Z").is_err());
}

#[test]
fn snapshot_instant_reads_a_system_clock_without_panicking() {
    // Callers hold a `SystemTime` and no opinion about whether the host clock is sane. A dead
    // CMOS battery hands back the epoch, and the refresh path must be able to report that as a
    // failure rather than taking the process down mid-acquisition.
    assert!(local_store::SnapshotInstant::from_system_time(std::time::SystemTime::now()).is_ok());
    assert!(local_store::SnapshotInstant::from_system_time(std::time::UNIX_EPOCH).is_err());
    assert!(
        local_store::SnapshotInstant::from_system_time(
            std::time::UNIX_EPOCH - std::time::Duration::from_secs(1)
        )
        .is_err()
    );
}

#[test]
fn latest_snapshot_metadata_round_trips_and_empty_store_has_none() {
    let mut store = SqliteStore::in_memory().unwrap();
    assert_eq!(store.latest_snapshot_meta().unwrap(), None);
    let meta = SnapshotMeta::new(
        local_store::SnapshotInstant::parse_rfc_3339("2026-07-25T08:09:10Z").unwrap(),
        "build-42".into(),
        "warframe-memory".into(),
    )
    .unwrap();
    store.replace_collection(&snapshot(vec![]), &meta).unwrap();

    assert_eq!(store.latest_snapshot_meta().unwrap(), Some(meta));
}

#[test]
fn a_ranked_row_keeps_its_rank_and_ceiling_across_a_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite3");
    let mut store = SqliteStore::open(&path).unwrap();
    store
        .replace_collection(
            &snapshot(vec![
                entry("serration", "Serration", Category::Mod, 3, false),
                entry("serration#10", "Serration", Category::Mod, 1, false).with_rank(10, Some(10)),
                // A riven's ceiling is unpublished, and an absent one must stay absent rather than
                // come back as zero, which would read as a maxed card.
                entry("riven#3", "Rifle Riven Mod", Category::Mod, 1, false).with_rank(3, None),
            ]),
            &SnapshotMeta::fake("build").unwrap(),
        )
        .unwrap();
    drop(store);

    let reopened = SqliteStore::open(&path).unwrap();
    let collection = reopened.load_collection().unwrap();
    let ranks: Vec<_> = collection
        .entries()
        .map(|entry| {
            (
                entry.item.id.as_str().to_owned(),
                entry.rank,
                entry.max_rank,
            )
        })
        .collect();

    assert_eq!(
        ranks,
        vec![
            ("riven#3".to_owned(), Some(3), None),
            ("serration".to_owned(), None, None),
            ("serration#10".to_owned(), Some(10), Some(10)),
        ]
    );
}

#[test]
fn an_equipped_count_survives_a_reopen_and_unknown_stays_unknown() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite3");
    let mut store = SqliteStore::open(&path).unwrap();
    store
        .replace_collection(
            &snapshot(vec![
                entry("redirection", "Redirection", Category::Mod, 175, false)
                    .with_equipped(Some(2)),
                entry("vitality", "Vitality", Category::Mod, 2, false).with_equipped(Some(0)),
                entry("braton", "Braton", Category::Weapon, 1, false),
            ]),
            &SnapshotMeta::fake("build").unwrap(),
        )
        .unwrap();
    drop(store);

    let reopened = SqliteStore::open(&path).unwrap();
    let collection = reopened.load_collection().unwrap();
    let equipped: Vec<_> = collection
        .entries()
        .map(|entry| (entry.item.id.as_str().to_owned(), entry.equipped))
        .collect();

    assert_eq!(
        equipped,
        vec![
            ("braton".to_owned(), None),
            ("redirection".to_owned(), Some(2)),
            ("vitality".to_owned(), Some(0)),
        ]
    );
}

#[test]
fn a_tradable_copy_count_survives_a_reopen_and_unknown_stays_unknown() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite3");
    let mut store = SqliteStore::open(&path).unwrap();
    store
        .replace_collection(
            &snapshot(vec![
                entry(
                    "prisma_shade",
                    "Prisma Shade",
                    Category::Companion,
                    6,
                    false,
                )
                .with_tradable_copies(Some(2)),
                entry("worn", "Worn", Category::Weapon, 1, false).with_tradable_copies(Some(0)),
                entry("serration", "Serration", Category::Mod, 3, false),
            ]),
            &SnapshotMeta::fake("build").unwrap(),
        )
        .unwrap();
    drop(store);

    let collection = SqliteStore::open(&path).unwrap().load_collection().unwrap();
    let tradable: Vec<_> = collection
        .entries()
        .map(|entry| (entry.item.id.as_str().to_owned(), entry.tradable_copies))
        .collect();

    assert_eq!(
        tradable,
        vec![
            ("prisma_shade".to_owned(), Some(2)),
            ("serration".to_owned(), None),
            ("worn".to_owned(), Some(0)),
        ]
    );
}

#[test]
fn saved_rivens_are_atomic_ordered_and_keep_complete_over_partial() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("inventory.sqlite");
    let mut store = SqliteStore::open(&path).unwrap();
    assert!(store.load_rivens().unwrap().is_none());
    store.save_rivens(1, false, b"partial").unwrap();
    store.save_rivens(2, true, b"complete").unwrap();
    store.save_rivens(3, false, b"partial newer").unwrap();
    store.save_rivens(1, true, b"complete older").unwrap();
    assert_eq!(
        store.load_rivens().unwrap().as_deref(),
        Some(b"complete".as_slice())
    );
    drop(store);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(
        store.load_rivens().unwrap().as_deref(),
        Some(b"complete".as_slice())
    );
}

#[test]
fn private_history_is_bounded_deduplicated_and_ordered_with_accepted_snapshots() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite3");
    let inventory = snapshot(vec![entry("lex", "Lex", Category::Weapon, 4, false)]);
    let meta = SnapshotMeta::fake("build").unwrap();
    {
        let mut store = SqliteStore::open(&path).unwrap();
        assert!(store.load_balance_history().unwrap().is_empty());
        store
            .replace_collection_with_history_ordered(&inventory, &meta, None, 2, Some(b"new"))
            .unwrap();
        store
            .replace_collection_with_history_ordered(&inventory, &meta, None, 1, Some(b"stale"))
            .unwrap();
        assert!(
            store
                .insert_data_event("trade", "manual:one", b"trade")
                .unwrap()
        );
        assert!(
            !store
                .insert_data_event("trade", "manual:one", b"trade")
                .unwrap()
        );
        assert!(
            store
                .insert_data_event("trade", "confirmed:one", b"confirmed")
                .unwrap()
        );
        assert!(!store.remove_manual_trade(b"confirmed").unwrap());
    }
    let mut store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.load_balance_history().unwrap(), vec![b"new".to_vec()]);
    assert_eq!(store.load_data_events("trade").unwrap().len(), 2);
    assert!(store.remove_manual_trade(b"trade").unwrap());
    assert_eq!(
        store.load_data_events("trade").unwrap(),
        vec![b"confirmed".to_vec()]
    );
}

#[test]
fn merge_history_unions_disjoint_histories_and_keeps_target_rows_on_overlap() {
    let directory = tempfile::tempdir().unwrap();
    let target_path = directory.path().join("target.sqlite3");
    let source_path = directory.path().join("source.sqlite3");
    let meta = SnapshotMeta::fake("build").unwrap();
    let sample =
        |at: u64, platinum: u64| format!("{{\"at\":{at},\"platinum\":{platinum}}}").into_bytes();
    {
        let mut store = SqliteStore::open(&target_path).unwrap();
        let inventory = snapshot(vec![entry("lex", "Lex", Category::Weapon, 4, false)]);
        store
            .replace_collection_with_history_ordered(
                &inventory,
                &meta,
                None,
                10,
                Some(&sample(200, 20)),
            )
            .unwrap();
        store
            .replace_collection_with_history_ordered(
                &inventory,
                &meta,
                None,
                20,
                Some(&sample(300, 30)),
            )
            .unwrap();
        store
            .insert_data_event("trade", "trade:200:1000", b"target-trade")
            .unwrap();
        store
            .insert_data_event("relic", "relic:300:1000", b"target-relic")
            .unwrap();
    }
    {
        let mut store = SqliteStore::open(&source_path).unwrap();
        let inventory = snapshot(vec![entry("lex", "Lex", Category::Weapon, 9, false)]);
        for (revision, at, platinum) in [(5, 100, 10), (6, 200, 999), (7, 400, 40)] {
            store
                .replace_collection_with_history_ordered(
                    &inventory,
                    &meta,
                    None,
                    revision,
                    Some(&sample(at, platinum)),
                )
                .unwrap();
        }
        store
            .insert_data_event("trade", "trade:200:1000", b"source-copy")
            .unwrap();
        store
            .insert_data_event("trade", "trade:100:1000", b"source-trade")
            .unwrap();
        store
            .insert_data_event("relic", "relic:100:1000", b"source-relic")
            .unwrap();
    }

    let dry = local_store::merge_history(&target_path, &source_path, true).unwrap();
    assert_eq!(dry.trades_added, 1);
    assert_eq!(dry.relics_added, 1);
    assert_eq!(dry.balances_added, 2);
    assert_eq!(dry.events_skipped_duplicates, 1);
    assert_eq!(dry.balances_skipped_duplicates, 1);
    {
        let store = SqliteStore::open(&target_path).unwrap();
        assert_eq!(store.load_data_events("trade").unwrap().len(), 1);
        assert_eq!(store.load_balance_history().unwrap().len(), 2);
    }

    let report = local_store::merge_history(&target_path, &source_path, false).unwrap();
    assert_eq!(report, dry);
    {
        let store = SqliteStore::open(&target_path).unwrap();
        // The target inventory is not merged: it keeps its own latest scan.
        assert_eq!(
            store
                .load_collection()
                .unwrap()
                .quantity(&ItemId::new("lex").unwrap()),
            4
        );
        let trades: Vec<String> = store
            .load_data_events("trade")
            .unwrap()
            .iter()
            .map(|body| String::from_utf8_lossy(body).into_owned())
            .collect();
        assert_eq!(trades.len(), 2);
        assert!(trades.iter().any(|body| body == "target-trade"));
        assert!(trades.iter().any(|body| body == "source-trade"));
        assert!(!trades.iter().any(|body| body == "source-copy"));
        assert_eq!(store.load_data_events("relic").unwrap().len(), 2);
        let mut balances: Vec<(u64, u64)> = store
            .load_balance_history()
            .unwrap()
            .iter()
            .map(|body| {
                let value: serde_json::Value = serde_json::from_slice(body).unwrap();
                (
                    value["at"].as_u64().unwrap(),
                    value["platinum"].as_u64().unwrap(),
                )
            })
            .collect();
        balances.sort();
        // Timestamp 200 keeps the target sample (20), not the source one (999).
        assert_eq!(balances, vec![(100, 10), (200, 20), (300, 30), (400, 40)]);
    }

    let again = local_store::merge_history(&target_path, &source_path, false).unwrap();
    assert_eq!(again.trades_added, 0);
    assert_eq!(again.relics_added, 0);
    assert_eq!(again.balances_added, 0);
    assert_eq!(again.events_skipped_duplicates, 3);
    assert_eq!(again.balances_skipped_duplicates, 3);
}
