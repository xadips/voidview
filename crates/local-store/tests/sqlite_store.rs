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
fn a_database_from_before_ranks_migrates_with_its_rows_intact() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE inventory (
                    item_id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    category TEXT NOT NULL,
                    quantity INTEGER NOT NULL CHECK (quantity >= 0),
                    mastered INTEGER NOT NULL CHECK (mastered IN (0, 1)),
                    image_name TEXT
                 );
                 CREATE TABLE snapshot_audit (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    observed_at TEXT NOT NULL CHECK (length(trim(observed_at)) > 0),
                    game_build TEXT NOT NULL CHECK (length(trim(game_build)) > 0),
                    source TEXT NOT NULL CHECK (length(trim(source)) > 0),
                    item_count INTEGER NOT NULL CHECK (item_count >= 0)
                 );
                 INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name)
                 VALUES ('paris', 'Paris', 'weapon', 2, 1, NULL);
                 PRAGMA user_version = 2;",
            )
            .unwrap();
    }

    let store = SqliteStore::open(&path).unwrap();
    let collection = store.load_collection().unwrap();
    let entries: Vec<_> = collection
        .entries()
        .map(|entry| (entry.item.name.clone(), entry.quantity, entry.rank))
        .collect();

    assert_eq!(entries, vec![("Paris".to_owned(), 2, None)]);
}

#[test]
fn a_database_from_before_artwork_migrates_with_its_rows_intact() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE inventory (
                    item_id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    category TEXT NOT NULL,
                    quantity INTEGER NOT NULL CHECK (quantity >= 0),
                    mastered INTEGER NOT NULL CHECK (mastered IN (0, 1))
                 );
                 CREATE TABLE snapshot_audit (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    observed_at TEXT NOT NULL CHECK (length(trim(observed_at)) > 0),
                    game_build TEXT NOT NULL CHECK (length(trim(game_build)) > 0),
                    source TEXT NOT NULL CHECK (length(trim(source)) > 0),
                    item_count INTEGER NOT NULL CHECK (item_count >= 0)
                 );
                 INSERT INTO inventory (item_id, name, category, quantity, mastered)
                 VALUES ('paris', 'Paris', 'weapon', 2, 1);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
    }

    let store = SqliteStore::open(&path).unwrap();
    let collection = store.load_collection().unwrap();
    let entries: Vec<_> = collection
        .entries()
        .map(|entry| (entry.item.name.clone(), entry.quantity, entry.equipped))
        .collect();

    assert_eq!(entries, vec![("Paris".to_owned(), 2, None)]);
}

#[test]
fn migration_removes_the_plaintext_credential_table() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("store.sqlite3");
    {
        let mut store = SqliteStore::open(&path).expect("initial schema");
        store
            .replace_collection(
                &snapshot(vec![entry("paris", "Paris", Category::Weapon, 3, true)]),
                &SnapshotMeta::fake("before-migration").unwrap(),
            )
            .expect("collection stored");
    }
    {
        let connection = rusqlite::Connection::open(&path).expect("connection opens");
        connection
            .execute_batch(
                "CREATE TABLE market_credential (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 token TEXT NOT NULL CHECK (length(trim(token)) > 0)
             );
             INSERT INTO market_credential VALUES (1, 'migration-fixture-token-abc');
             PRAGMA user_version = 5;",
            )
            .expect("legacy token stored");
    }
    {
        let store = SqliteStore::open(&path).expect("v5 database migrates");
        assert_eq!(
            store
                .load_collection()
                .unwrap()
                .quantity(&ItemId::new("paris").unwrap()),
            3
        );
        assert_eq!(store.audit_count().unwrap(), 1);
    }
    let connection = rusqlite::Connection::open(&path).expect("connection opens");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("schema version queried");
    assert_eq!(version, 6);
    let count: u32 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'market_credential'",
        [],
        |row| row.get(0),
    ).expect("schema queried");
    assert_eq!(count, 0);
    drop(connection);
    let bytes = std::fs::read(&path).expect("database read");
    assert!(
        !bytes
            .windows(b"migration-fixture-token-abc".len())
            .any(|window| window == b"migration-fixture-token-abc")
    );
}

#[test]
fn a_version_three_database_migrates_to_the_current_schema() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("store.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).expect("connection opens");
        connection
            .execute_batch(include_str!("../src/schema_v3.sql"))
            .expect("v3 schema applies");
        connection
            .execute(
                "INSERT INTO inventory (item_id, name, category, quantity, mastered)
                 VALUES ('paris', 'Paris', 'weapon', 2, 1)",
                [],
            )
            .expect("existing inventory row inserts");
        connection
            .pragma_update(None, "user_version", 3)
            .expect("version set");
    }

    let store = SqliteStore::open(&path).expect("v3 database migrates");

    assert_eq!(
        store
            .load_collection()
            .expect("collection loads")
            .quantity(&ItemId::new("paris").unwrap()),
        2
    );
}

#[test]
fn a_version_four_database_migrates_to_five_with_equip_state_unknown() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path = directory.path().join("store.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).expect("connection opens");
        connection
            .execute_batch(include_str!("../src/schema_v4.sql"))
            .expect("v4 schema applies");
        connection
            .execute(
                "INSERT INTO inventory (item_id, name, category, quantity, mastered)
                 VALUES ('paris', 'Paris', 'weapon', 2, 1)",
                [],
            )
            .expect("existing inventory row inserts");
        connection
            .pragma_update(None, "user_version", 4)
            .expect("version set");
    }

    let mut store = SqliteStore::open(&path).expect("v4 database migrates");
    let migrated: Vec<_> = store
        .load_collection()
        .expect("collection loads")
        .entries()
        .map(|entry| (entry.item.name.clone(), entry.quantity, entry.equipped))
        .collect();
    assert_eq!(migrated, vec![("Paris".to_owned(), 2, None)]);

    // The migrated table holds the count from the next read on.
    store
        .replace_collection(
            &snapshot(vec![
                entry("vitality", "Vitality", Category::Mod, 2, false).with_equipped(Some(1)),
            ]),
            &SnapshotMeta::fake("build").unwrap(),
        )
        .expect("a migrated store takes a snapshot");
    let stored: Vec<_> = store
        .load_collection()
        .expect("collection loads")
        .entries()
        .map(|entry| entry.equipped)
        .collect();
    assert_eq!(stored, vec![Some(1)]);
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
