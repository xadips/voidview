//! Bounded account snapshot extensions.
use rusqlite::{OptionalExtension, params};
use warframe_domain::{Collection, InventorySnapshot};

use super::{SnapshotMeta, SqliteStore, StoreError, encode_category};

type SavedFacts = (i64, Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);
type SavedFactsInput<'a> = (&'a [u8], Option<&'a [u8]>, Option<&'a [u8]>);
type FactsInput<'a> = (Option<&'a [u8]>, Option<&'a [u8]>, Option<&'a [u8]>);

impl SqliteStore {
    /// Load the optional normalized Riven extension. Legacy stores have no extension table.
    pub fn load_rivens(&self) -> Result<Option<Vec<u8>>, StoreError> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='riven_snapshot')",
            [], |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        let mut statement = self
            .connection
            .prepare("SELECT body FROM riven_snapshot WHERE id=1 AND length(body)<=?1")?;
        let mut rows = statement.query([16_i64 * 1024 * 1024])?;
        rows.next()?
            .map(|row| row.get(0).map_err(StoreError::from))
            .transpose()
    }

    /// Replace the normalized snapshot atomically, keeping a complete observation over a partial
    /// one and preventing delayed workers from overwriting a newer observation.
    pub fn save_rivens(
        &mut self,
        revision: u64,
        complete: bool,
        body: &[u8],
    ) -> Result<(), StoreError> {
        self.save_rivens_validated(revision, complete, body, |_| true)
    }

    /// Atomically discard an invalid old snapshot before applying completeness and ordering rules.
    pub fn save_rivens_validated(
        &mut self,
        revision: u64,
        complete: bool,
        body: &[u8],
        valid: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), StoreError> {
        if body.len() > 16 * 1024 * 1024 {
            return Err(StoreError::Schema("Riven snapshot too large".into()));
        }
        let revision =
            i64::try_from(revision).map_err(|_| StoreError::IntegerOutOfRange(i64::MAX))?;
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS riven_snapshot (id INTEGER PRIMARY KEY CHECK (id=1), revision INTEGER NOT NULL, complete INTEGER NOT NULL CHECK (complete IN (0,1)), body BLOB NOT NULL)")?;
        let old: Option<Option<Vec<u8>>> = {
            let mut statement = transaction.prepare("SELECT CASE WHEN length(body)<=?1 THEN body ELSE NULL END FROM riven_snapshot WHERE id=1")?;
            let mut rows = statement.query([16_i64 * 1024 * 1024])?;
            rows.next()?.map(|row| row.get(0)).transpose()?
        };
        if old.is_some_and(|body| body.as_deref().is_none_or(|body| !valid(body))) {
            transaction.execute("DELETE FROM riven_snapshot WHERE id=1", [])?;
        }
        transaction.execute("INSERT INTO riven_snapshot (id, revision, complete, body) VALUES (1, ?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision, complete=excluded.complete, body=excluded.body WHERE excluded.revision > riven_snapshot.revision AND (excluded.complete = 1 OR riven_snapshot.complete = 0)", params![revision, complete, body])?;
        transaction.commit()?;
        Ok(())
    }
    /// Save normalized account evidence with its collection and audit record atomically.
    pub fn replace_collection_with_facts(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        facts: Option<&[u8]>,
    ) -> Result<(), StoreError> {
        if facts.is_some_and(|body| body.len() > 16 * 1024 * 1024) {
            return Err(StoreError::Schema("account snapshot too large".into()));
        }
        self.replace_collection_with_hook(snapshot, meta, facts, || Ok(()))
    }

    /// Serialize accepted writes and prevent an older worker replacing a newer snapshot.
    pub fn replace_collection_with_facts_ordered(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        facts: Option<&[u8]>,
        revision: u64,
    ) -> Result<(), StoreError> {
        if facts.is_some_and(|body| body.len() > 16 * 1024 * 1024) {
            return Err(StoreError::Schema("account snapshot too large".into()));
        }
        let revision =
            i64::try_from(revision).map_err(|_| StoreError::IntegerOutOfRange(i64::MAX))?;
        self.replace_collection_ordered_with_hook(
            snapshot,
            meta,
            (facts, None, None),
            Some(revision),
            None,
            || Ok(()),
        )
    }

    /// Save a separate newer extension with the same audit identity.
    pub fn replace_collection_with_extra_facts_ordered(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        facts: Option<SavedFactsInput<'_>>,
        revision: u64,
    ) -> Result<(), StoreError> {
        if facts.is_some_and(|(base, extended, extra)| {
            base.len() > 16 * 1024 * 1024
                || extended.is_some_and(|body| body.len() > 16 * 1024 * 1024)
                || extra.is_some_and(|body| body.len() > 16 * 1024 * 1024)
        }) {
            return Err(StoreError::Schema("account snapshot too large".into()));
        }
        let revision =
            i64::try_from(revision).map_err(|_| StoreError::IntegerOutOfRange(i64::MAX))?;
        let (base, extended, extra) = facts
            .map_or((None, None, None), |(base, extended, extra)| {
                (Some(base), extended, extra)
            });
        self.replace_collection_ordered_with_hook(
            snapshot,
            meta,
            (base, extended, extra),
            Some(revision),
            None,
            || Ok(()),
        )
    }

    /// Atomically record a bounded normalized balance sample only when this snapshot wins.
    pub fn replace_collection_with_history_ordered(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        facts: Option<SavedFactsInput<'_>>,
        revision: u64,
        sample: Option<&[u8]>,
    ) -> Result<(), StoreError> {
        if sample.is_some_and(|body| body.len() > 4096) {
            return Err(StoreError::Schema("balance sample too large".into()));
        }
        if facts.is_some_and(|(base, extended, extra)| {
            base.len() > 16 * 1024 * 1024
                || extended.is_some_and(|v| v.len() > 16 * 1024 * 1024)
                || extra.is_some_and(|v| v.len() > 16 * 1024 * 1024)
        }) {
            return Err(StoreError::Schema("account snapshot too large".into()));
        }
        let revision =
            i64::try_from(revision).map_err(|_| StoreError::IntegerOutOfRange(i64::MAX))?;
        let (base, extended, extra) = facts
            .map_or((None, None, None), |(base, extended, extra)| {
                (Some(base), extended, extra)
            });
        self.replace_collection_ordered_with_hook(
            snapshot,
            meta,
            (base, extended, extra),
            Some(revision),
            sample,
            || Ok(()),
        )
    }

    /// Read bounded normalized samples; old databases need no migration.
    pub fn load_balance_history(&self) -> Result<Vec<Vec<u8>>, StoreError> {
        let exists: bool = self.connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='data_balances')", [], |row| row.get(0))?;
        if !exists {
            return Ok(Vec::new());
        }
        let mut stmt = self.connection.prepare("SELECT body FROM data_balances WHERE length(body)<=4096 ORDER BY revision DESC LIMIT 10000")?;
        let mut rows = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<Vec<u8>>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Read bounded private event bodies, ordered by insertion.
    pub fn load_data_events(&self, kind: &str) -> Result<Vec<Vec<u8>>, StoreError> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='data_events')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(Vec::new());
        }
        let mut stmt = self.connection.prepare("SELECT body FROM data_events WHERE kind=?1 AND length(body)<=4096 ORDER BY id DESC LIMIT 10000")?;
        let mut rows = stmt
            .query_map([kind], |row| row.get(0))?
            .collect::<Result<Vec<Vec<u8>>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// Add an event once per stable key, keeping storage bounded.
    pub fn insert_data_event(
        &mut self,
        kind: &str,
        key: &str,
        body: &[u8],
    ) -> Result<bool, StoreError> {
        if !matches!(kind, "trade" | "relic")
            || key.is_empty()
            || key.len() > 4096
            || body.len() > 4096
        {
            return Err(StoreError::Schema("invalid history event".into()));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS data_events (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, event_key TEXT NOT NULL, body BLOB NOT NULL, UNIQUE(kind,event_key))")?;
        let inserted = transaction.execute(
            "INSERT OR IGNORE INTO data_events(kind,event_key,body) VALUES (?1,?2,?3)",
            params![kind, key, body],
        )? != 0;
        transaction.execute("DELETE FROM data_events WHERE kind=?1 AND id NOT IN (SELECT id FROM data_events WHERE kind=?1 ORDER BY id DESC LIMIT 10000)", [kind])?;
        transaction.commit()?;
        Ok(inserted)
    }

    /// Remove an exact manual entry; automatic evidence is not editable here.
    pub fn remove_manual_trade(&mut self, body: &[u8]) -> Result<bool, StoreError> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='data_events')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        Ok(self.connection.execute(
            "DELETE FROM data_events WHERE kind='trade' AND event_key LIKE 'manual:%' AND body=?1",
            [body],
        )? != 0)
    }

    /// Load extended facts only when they belong to the latest collection audit.
    pub fn load_collection_extended_facts(&self) -> Result<Option<(i64, Vec<u8>)>, StoreError> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='collection_facts_extended')",
            [], |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        let mut statement = self.connection.prepare(
            "SELECT audit.id, facts.body FROM collection_facts_extended facts JOIN snapshot_audit audit ON audit.id=facts.audit_id WHERE facts.id=1 AND audit.id=(SELECT MAX(id) FROM snapshot_audit) AND length(facts.body)<=?1"
        )?;
        let mut rows = statement.query([16_i64 * 1024 * 1024])?;
        rows.next()?
            .map(|row| Ok((row.get(0)?, row.get(1)?)))
            .transpose()
    }

    /// Legacy stores without an evidence record return no facts.
    pub fn load_collection_facts(&self) -> Result<Option<(i64, Vec<u8>)>, StoreError> {
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='collection_facts')", [], |row| row.get(0)
        )?;
        if !exists {
            return Ok(None);
        }
        let mut statement = self.connection.prepare(
            "SELECT audit.id, facts.body FROM collection_facts facts JOIN snapshot_audit audit ON audit.id=facts.audit_id WHERE facts.id=1 AND audit.id=(SELECT MAX(id) FROM snapshot_audit) AND length(facts.body)<=?1"
        )?;
        let mut rows = statement.query([16_i64 * 1024 * 1024])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some((row.get(0)?, row.get(1)?)))
    }

    /// Read all evidence from one SQLite snapshot, tolerating the old schema.
    pub fn load_collection_facts_with_extra(&self) -> Result<Option<SavedFacts>, StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        let base = self.load_collection_facts()?;
        let extended = self.load_collection_extended_facts()?;
        let has_extra: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('collection_facts_extended') WHERE name='extra')", [], |row| row.get(0))?;
        let extra: Option<Vec<u8>> = if let (true, Some((audit_id, _))) = (has_extra, &base) {
            transaction.query_row("SELECT extra FROM collection_facts_extended WHERE id=1 AND audit_id=?1 AND typeof(extra)='blob' AND length(extra)<=?2", params![audit_id, 16_i64 * 1024 * 1024], |row| row.get(0)).optional()?
        } else {
            None
        };
        transaction.commit()?;
        Ok(base.map(|(id, body)| {
            (
                id,
                body,
                extended
                    .filter(|(audit, _)| *audit == id)
                    .map(|(_, body)| body),
                extra,
            )
        }))
    }

    /// Read quantities, audit identity, and metadata from the same SQLite snapshot.
    pub fn load_collection_with_audit(
        &self,
    ) -> Result<(Collection, Option<SnapshotMeta>, Option<i64>), StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        let collection = self.load_collection()?;
        let meta = self.latest_snapshot_meta()?;
        let id =
            transaction.query_row("SELECT MAX(id) FROM snapshot_audit", [], |row| row.get(0))?;
        transaction.commit()?;
        Ok((collection, meta, id))
    }
    pub(super) fn replace_collection_with_hook<F>(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        facts: Option<&[u8]>,
        after_delete: F,
    ) -> Result<(), StoreError>
    where
        F: FnOnce() -> Result<(), StoreError>,
    {
        self.replace_collection_ordered_with_hook(
            snapshot,
            meta,
            (facts, None, None),
            None,
            None,
            after_delete,
        )
    }

    fn replace_collection_ordered_with_hook<F>(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
        (facts, extended, extra): FactsInput<'_>,
        revision: Option<i64>,
        sample: Option<&[u8]>,
        after_delete: F,
    ) -> Result<(), StoreError>
    where
        F: FnOnce() -> Result<(), StoreError>,
    {
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(revision) = revision {
            transaction.execute_batch("CREATE TABLE IF NOT EXISTS collection_order (id INTEGER PRIMARY KEY CHECK (id=1), revision INTEGER NOT NULL)")?;
            let current: Option<i64> = transaction
                .query_row(
                    "SELECT revision FROM collection_order WHERE id=1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if current.is_some_and(|current| current >= revision) {
                transaction.commit()?;
                return Ok(());
            }
            transaction.execute("INSERT INTO collection_order (id, revision) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision", [revision])?;
        }
        if let (Some(revision), Some(body)) = (revision, sample) {
            transaction.execute_batch("CREATE TABLE IF NOT EXISTS data_balances (revision INTEGER PRIMARY KEY, body BLOB NOT NULL)")?;
            transaction.execute(
                "INSERT INTO data_balances (revision,body) VALUES (?1,?2)",
                params![revision, body],
            )?;
            transaction.execute("DELETE FROM data_balances WHERE revision NOT IN (SELECT revision FROM data_balances ORDER BY revision DESC LIMIT 10000)", [])?;
        }
        transaction.execute("DELETE FROM inventory", [])?;
        after_delete()?;
        {
            let mut statement = transaction.prepare(
                "INSERT INTO inventory \
                 (item_id, name, category, quantity, mastered, image_name, rank, max_rank, \
                 equipped, tradable_copies) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for entry in snapshot.entries() {
                let category = encode_category(entry.item.category)?;
                statement.execute(params![
                    entry.item.id.as_str(),
                    entry.item.name,
                    category,
                    i64::from(entry.quantity),
                    entry.mastered,
                    entry.item.image_name,
                    entry.rank,
                    entry.max_rank,
                    entry.equipped,
                    entry.tradable_copies,
                ])?;
            }
        }
        let item_count = i64::try_from(snapshot.entries().len())
            .map_err(|_| StoreError::IntegerOutOfRange(i64::MAX))?;
        transaction.execute(
            "INSERT INTO snapshot_audit (observed_at, game_build, source, item_count) \
             VALUES (?1, ?2, ?3, ?4)",
            params![
                meta.observed_at.unix_seconds().to_string(),
                meta.game_build,
                meta.source,
                item_count
            ],
        )?;
        let audit_id = transaction.last_insert_rowid();
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS collection_facts (id INTEGER PRIMARY KEY CHECK (id=1), audit_id INTEGER NOT NULL, body BLOB NOT NULL, FOREIGN KEY(audit_id) REFERENCES snapshot_audit(id))")?;
        transaction.execute("DELETE FROM collection_facts", [])?;
        if let Some(body) = facts {
            transaction.execute(
                "INSERT INTO collection_facts (id,audit_id,body) VALUES (1,?1,?2)",
                params![audit_id, body],
            )?;
        }
        let extended_exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='collection_facts_extended')",
            [], |row| row.get(0),
        )?;
        if extended_exists {
            transaction.execute("DELETE FROM collection_facts_extended", [])?;
        }
        if let Some(body) = extended {
            transaction.execute_batch("CREATE TABLE IF NOT EXISTS collection_facts_extended (id INTEGER PRIMARY KEY CHECK (id=1), audit_id INTEGER NOT NULL, body BLOB NOT NULL, FOREIGN KEY(audit_id) REFERENCES snapshot_audit(id))")?;
            let has_extra: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('collection_facts_extended') WHERE name='extra')", [], |row| row.get(0))?;
            if !has_extra {
                transaction
                    .execute_batch("ALTER TABLE collection_facts_extended ADD COLUMN extra BLOB")?;
            }
            transaction.execute("INSERT INTO collection_facts_extended (id,audit_id,body,extra) VALUES (1,?1,?2,?3)", params![audit_id, body, extra])?;
        }
        transaction.commit()?;
        Ok(())
    }
}
