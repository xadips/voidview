//! Bounded trade, relic and balance history, changed as one unit. Bodies are opaque here except
//! for the event time, which decides what the limit keeps.
use std::error::Error;
use std::path::{Path, PathBuf};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

use super::{SqliteStore, StoreError};

/// Trades, relics and balances each keep this many rows, the newest by event time.
pub const HISTORY_LIMIT: usize = 10_000;
const MAX_FIELD: usize = 4096;
const TRADE: &str = "trade";
const RELIC: &str = "relic";

pub struct StoredEvent {
    pub key: String,
    pub body: Vec<u8>,
}

pub struct StoredBalance {
    pub revision: i64,
    pub body: Vec<u8>,
}

/// Every kept row, oldest first.
#[derive(Default)]
pub struct StoredHistory {
    pub trades: Vec<StoredEvent>,
    pub relics: Vec<StoredEvent>,
    pub balances: Vec<StoredBalance>,
}

pub struct EventChange {
    /// The key of the stored row this one replaces; `None` adds a row.
    pub replaces: Option<String>,
    pub key: String,
    pub body: Vec<u8>,
}

pub struct BalanceChange {
    /// The stored row this one replaces; `None` adds a row.
    pub revision: Option<i64>,
    pub body: Vec<u8>,
}

#[derive(Default)]
pub struct HistoryChanges {
    pub trades: Vec<EventChange>,
    pub relics: Vec<EventChange>,
    pub balances: Vec<BalanceChange>,
}

impl HistoryChanges {
    fn is_empty(&self) -> bool {
        self.trades.is_empty() && self.relics.is_empty() && self.balances.is_empty()
    }

    fn fits(&self) -> bool {
        self.trades.iter().chain(&self.relics).all(|event| {
            !event.key.is_empty() && event.key.len() <= MAX_FIELD && event.body.len() <= MAX_FIELD
        }) && self.balances.iter().all(|row| row.body.len() <= MAX_FIELD)
    }
}

/// The copy of `database` made before an import, and the name it is written under first.
pub fn import_backup_files(database: &Path) -> [PathBuf; 2] {
    [".before-import", ".before-import.tmp"].map(|suffix| {
        let mut name = database.as_os_str().to_owned();
        name.push(suffix);
        name.into()
    })
}

impl SqliteStore {
    /// Read the bounded history; old databases need no migration.
    pub fn load_history(&self) -> Result<StoredHistory, StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        let history = read_history(&transaction)?;
        transaction.commit()?;
        Ok(history)
    }

    /// Let `plan` turn the stored history into changes and save them, all in one transaction.
    /// Any failure, including one from `plan`, leaves the database as it was.
    pub fn update_history<T>(
        &mut self,
        plan: impl FnOnce(StoredHistory) -> Result<(HistoryChanges, T), StoreError>,
    ) -> Result<T, StoreError> {
        self.change_history(false, plan)
    }

    /// [`Self::update_history`], first copying a database that is about to change to
    /// [`import_backup_files`]. An in-memory store has no file to copy.
    pub fn update_history_with_backup<T>(
        &mut self,
        plan: impl FnOnce(StoredHistory) -> Result<(HistoryChanges, T), StoreError>,
    ) -> Result<T, StoreError> {
        self.change_history(true, plan)
    }

    fn change_history<T>(
        &mut self,
        backup: bool,
        plan: impl FnOnce(StoredHistory) -> Result<(HistoryChanges, T), StoreError>,
    ) -> Result<T, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (changes, result) = plan(read_history(&transaction)?)?;
        if changes.is_empty() {
            return Ok(result);
        }
        if !changes.fits() {
            return Err(StoreError::Schema("invalid history row".into()));
        }
        // The write lock is held and nothing is written yet, so the copy is exactly the state
        // the changes were planned against.
        if backup && let Some(database) = &self.database_path {
            back_up(database).map_err(StoreError::Backup)?;
        }
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS data_events (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, event_key TEXT NOT NULL, body BLOB NOT NULL, UNIQUE(kind,event_key)); \
             CREATE TABLE IF NOT EXISTS data_balances (revision INTEGER PRIMARY KEY, body BLOB NOT NULL)",
        )?;
        write_events(&transaction, TRADE, &changes.trades)?;
        write_events(&transaction, RELIC, &changes.relics)?;
        write_balances(&transaction, &changes.balances)?;
        prune_events(&transaction, TRADE)?;
        prune_events(&transaction, RELIC)?;
        prune_balances(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    /// Remove one manual entry; automatic evidence is not editable here.
    pub fn remove_manual_trade(&mut self, key: &str) -> Result<bool, StoreError> {
        if !table_exists(&self.connection, "data_events")? {
            return Ok(false);
        }
        Ok(self.connection.execute(
            "DELETE FROM data_events WHERE kind='trade' AND event_key=?1 AND event_key LIKE 'manual:%'",
            [key],
        )? != 0)
    }
}

/// When a row happened: a relic body is the bare time, the others have an `at` field.
/// `None` for an unreadable body, which orders before every real time.
fn event_time(body: &[u8]) -> Option<u64> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Timed {
        Bare(u64),
        Row { at: u64 },
    }
    match serde_json::from_slice(body).ok()? {
        Timed::Bare(at) | Timed::Row { at } => Some(at),
    }
}

fn table_exists(connection: &Connection, name: &str) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )?)
}

fn read_history(connection: &Connection) -> Result<StoredHistory, StoreError> {
    Ok(StoredHistory {
        trades: read_events(connection, TRADE)?,
        relics: read_events(connection, RELIC)?,
        balances: read_balances(connection)?,
    })
}

fn read_events(connection: &Connection, kind: &str) -> Result<Vec<StoredEvent>, StoreError> {
    if !table_exists(connection, "data_events")? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        "SELECT event_key, CAST(body AS BLOB) FROM data_events WHERE kind=?1 AND length(body)<=4096",
    )?;
    let mut rows = statement
        .query_map([kind], |row| {
            Ok(StoredEvent {
                key: row.get(0)?,
                body: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort_by_cached_key(|row| (event_time(&row.body), row.key.clone()));
    rows.drain(..rows.len().saturating_sub(HISTORY_LIMIT));
    Ok(rows)
}

fn read_balances(connection: &Connection) -> Result<Vec<StoredBalance>, StoreError> {
    if !table_exists(connection, "data_balances")? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        "SELECT revision, CAST(body AS BLOB) FROM data_balances WHERE length(body)<=4096",
    )?;
    let mut rows = statement
        .query_map([], |row| {
            Ok(StoredBalance {
                revision: row.get(0)?,
                body: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort_by_cached_key(|row| (event_time(&row.body), row.revision));
    rows.drain(..rows.len().saturating_sub(HISTORY_LIMIT));
    Ok(rows)
}

fn write_events(
    connection: &Connection,
    kind: &str,
    changes: &[EventChange],
) -> Result<(), StoreError> {
    // OR REPLACE: only a row whose body could not be read can still hold a wanted key.
    let mut add = connection
        .prepare("INSERT OR REPLACE INTO data_events(kind,event_key,body) VALUES (?1,?2,?3)")?;
    let mut replace = connection.prepare(
        "UPDATE OR REPLACE data_events SET event_key=?2, body=?3 WHERE kind=?1 AND event_key=?4",
    )?;
    for change in changes {
        let written = match &change.replaces {
            None => add.execute(params![kind, change.key, change.body])?,
            Some(old) => replace.execute(params![kind, change.key, change.body, old])?,
        };
        if written == 0 {
            return Err(StoreError::Schema(
                "a history row to replace is gone".into(),
            ));
        }
    }
    Ok(())
}

fn write_balances(connection: &Connection, changes: &[BalanceChange]) -> Result<(), StoreError> {
    // Snapshots own the revisions from 0 up and must stay newer than every one they find, so
    // added rows count down from -1.
    let mut lowest: i64 = connection.query_row(
        "SELECT MIN(0, COALESCE(MIN(revision),0)) FROM data_balances",
        [],
        |row| row.get(0),
    )?;
    let mut write =
        connection.prepare("INSERT OR REPLACE INTO data_balances(revision,body) VALUES (?1,?2)")?;
    for change in changes {
        let revision = match change.revision {
            Some(revision) => revision,
            None => {
                lowest = lowest
                    .checked_sub(1)
                    .ok_or(StoreError::IntegerOutOfRange(i64::MIN))?;
                lowest
            }
        };
        write.execute(params![revision, change.body])?;
    }
    Ok(())
}

fn prune_events(connection: &Connection, kind: &str) -> Result<(), StoreError> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM data_events WHERE kind=?1",
        [kind],
        |row| row.get(0),
    )?;
    if !over_limit(count) {
        return Ok(());
    }
    let mut statement = connection.prepare(
        "SELECT id, event_key, CASE WHEN length(body)<=4096 THEN CAST(body AS BLOB) ELSE X'' END \
         FROM data_events WHERE kind=?1",
    )?;
    let rows = statement
        .query_map([kind], |row| {
            let body: Vec<u8> = row.get(2)?;
            Ok(((event_time(&body), row.get::<_, String>(1)?), row.get(0)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    delete_oldest(connection, "DELETE FROM data_events WHERE id=?1", rows)
}

/// Apply the limit after a snapshot or a merge added samples.
pub(super) fn prune_balances(connection: &Connection) -> Result<(), StoreError> {
    let count: i64 =
        connection.query_row("SELECT COUNT(*) FROM data_balances", [], |row| row.get(0))?;
    if !over_limit(count) {
        return Ok(());
    }
    let mut statement = connection.prepare(
        "SELECT revision, CASE WHEN length(body)<=4096 THEN CAST(body AS BLOB) ELSE X'' END \
         FROM data_balances",
    )?;
    let rows = statement
        .query_map([], |row| {
            let (revision, body): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
            Ok(((event_time(&body), revision), revision))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    delete_oldest(
        connection,
        "DELETE FROM data_balances WHERE revision=?1",
        rows,
    )
}

fn over_limit(count: i64) -> bool {
    usize::try_from(count).is_ok_and(|count| count > HISTORY_LIMIT)
}

fn delete_oldest<K: Ord>(
    connection: &Connection,
    delete: &str,
    mut rows: Vec<(K, i64)>,
) -> Result<(), StoreError> {
    rows.sort_by(|(a, _), (b, _)| b.cmp(a));
    let mut delete = connection.prepare(delete)?;
    for (_, id) in rows.iter().skip(HISTORY_LIMIT) {
        delete.execute([id])?;
    }
    Ok(())
}

fn back_up(database: &Path) -> Result<(), Box<dyn Error + Send + Sync>> {
    let [backup, temporary] = import_backup_files(database);
    // One left behind by a crash must not be copied into.
    remove_if_present(&temporary)?;
    let copied = copy_database(database, &temporary)
        .and_then(|()| std::fs::rename(&temporary, &backup).map_err(Into::into));
    if copied.is_err() {
        let _ = remove_if_present(&temporary);
    }
    copied
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// SQLite refuses to back up from the connection that holds the write lock, so this reads the
/// last committed state through a second one.
fn copy_database(from: &Path, to: &Path) -> Result<(), Box<dyn Error + Send + Sync>> {
    let source = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut target = Connection::open(to)?;
    // A failed copy is deleted, so its journal need not reach the disk.
    target.pragma_update(None, "journal_mode", "MEMORY")?;
    let step = Backup::new(&source, &mut target)?.step(-1)?;
    if step != StepResult::Done {
        return Err("the database is in use".into());
    }
    target.close().map_err(|(_, error)| error)?;
    Ok(())
}
