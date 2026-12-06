#![forbid(unsafe_code)]

mod account;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params, types::Value};
use serde::Serialize;
use thiserror::Error;
use warframe_domain::{
    CatalogItem, Category, Collection, DomainError, InventoryEntry, InventorySnapshot, ItemId,
};

const SCHEMA_VERSION: i64 = 6;
const SCHEMA_SQL: &str = include_str!("schema.sql");

/// Snapshot time represented as ordered Unix seconds.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct SnapshotInstant(i64);

impl SnapshotInstant {
    /// Reject implausible seconds, including millisecond values that would otherwise store a
    /// year-55000 timestamp. The accepted range is exactly representable by JavaScript `Date`.
    const PLAUSIBLE: std::ops::RangeInclusive<i64> = 946_684_800..=20_000_000_000;

    pub fn from_unix_seconds(seconds: i64) -> Result<Self, StoreError> {
        Self::PLAUSIBLE
            .contains(&seconds)
            .then_some(Self(seconds))
            .ok_or_else(|| StoreError::InvalidSnapshotTime(seconds.to_string()))
    }

    /// Convert a host clock, rejecting pre-epoch and implausible values so callers can report
    /// failure instead of panicking.
    pub fn from_system_time(time: SystemTime) -> Result<Self, StoreError> {
        let seconds = time
            .duration_since(UNIX_EPOCH)
            .map_err(|_| StoreError::InvalidSnapshotTime("before the Unix epoch".to_owned()))?
            .as_secs();
        Self::from_unix_seconds(
            i64::try_from(seconds)
                .map_err(|_| StoreError::InvalidSnapshotTime(seconds.to_string()))?,
        )
    }

    /// Parse the UTC RFC 3339 form published by warframe.market.
    pub fn parse_rfc_3339(value: &str) -> Result<Self, StoreError> {
        let value = value.trim();
        let invalid = || StoreError::InvalidSnapshotTime(value.to_owned());
        let (date, clock) = value.split_once('T').ok_or_else(invalid)?;
        let clock = clock.strip_suffix('Z').ok_or_else(invalid)?;
        let mut date_parts = date.split('-');
        let year = date_parts
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        let month: u8 = date_parts
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        let day = date_parts
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        if date_parts.next().is_some() {
            return Err(invalid());
        }
        let mut clock_parts = clock.split(':');
        let hour = clock_parts
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        let minute = clock_parts
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        let seconds = clock_parts.next().ok_or_else(invalid)?;
        if clock_parts.next().is_some() {
            return Err(invalid());
        }
        let (seconds, fraction) = seconds
            .split_once('.')
            .map_or((seconds, None), |(seconds, fraction)| {
                (seconds, Some(fraction))
            });
        if fraction.is_some_and(|digits| {
            digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit())
        }) {
            return Err(invalid());
        }
        let second = seconds.parse().map_err(|_| invalid())?;
        let month = time::Month::try_from(month).map_err(|_| invalid())?;
        let date = time::Date::from_calendar_date(year, month, day).map_err(|_| invalid())?;
        let clock = time::Time::from_hms(hour, minute, second).map_err(|_| invalid())?;
        Self::from_unix_seconds(date.with_time(clock).assume_utc().unix_timestamp())
    }

    /// Read legacy Unix seconds or current RFC 3339 timestamps.
    fn parse_persisted(value: &str) -> Result<Self, StoreError> {
        let value = value.trim();
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            Self::from_unix_seconds(
                value
                    .parse()
                    .map_err(|_| StoreError::InvalidSnapshotTime(value.to_owned()))?,
            )
        } else {
            Self::parse_rfc_3339(value)
        }
    }

    pub fn unix_seconds(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("invalid domain data: {0}")]
    Domain(#[from] DomainError),
    #[error("invalid category wire value: {0}")]
    Category(#[from] serde_json::Error),
    #[error("snapshot metadata fields must not be blank")]
    InvalidMetadata,
    #[error("invalid snapshot time: {0}")]
    InvalidSnapshotTime(String),

    #[error("database schema version {0} is not supported")]
    UnsupportedSchemaVersion(i64),
    #[error("invalid database schema: {0}")]
    Schema(String),
    #[error("corrupt inventory row {item_id:?}, field {field}: {detail}")]
    CorruptRow {
        item_id: String,
        field: &'static str,
        detail: String,
    },
    #[error("stored integer is outside the domain range: {0}")]
    IntegerOutOfRange(i64),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SnapshotMeta {
    observed_at: SnapshotInstant,
    game_build: String,
    source: String,
}

impl SnapshotMeta {
    pub fn new(
        observed_at: SnapshotInstant,
        game_build: String,
        source: String,
    ) -> Result<Self, StoreError> {
        if [&game_build, &source]
            .into_iter()
            .any(|field| field.trim().is_empty())
        {
            return Err(StoreError::InvalidMetadata);
        }
        Ok(Self {
            observed_at,
            game_build,
            source,
        })
    }

    pub fn fake(build: impl Into<String>) -> Result<Self, StoreError> {
        Self::new(
            SnapshotInstant::parse_rfc_3339("2000-01-01T00:00:00Z")?,
            build.into(),
            "test-fixture".to_owned(),
        )
    }

    pub fn observed_at(&self) -> SnapshotInstant {
        self.observed_at
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn game_build(&self) -> &str {
        &self.game_build
    }

    pub fn is_fake(&self) -> bool {
        self.source == "test-fixture"
    }
}

pub struct SqliteStore {
    connection: Connection,
    database_path: Option<PathBuf>,
}

impl SqliteStore {
    /// The backing database path, or `None` for an in-memory store.
    pub fn database_path(&self) -> Option<&Path> {
        self.database_path.as_deref()
    }
    pub fn in_memory() -> Result<Self, StoreError> {
        Self::from_connection(Connection::open_in_memory()?, None)
    }

    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::from_connection(Connection::open(path)?, Some(path.to_owned()))
    }

    fn from_connection(
        mut connection: Connection,
        database_path: Option<PathBuf>,
    ) -> Result<Self, StoreError> {
        connection.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => initialize_schema(&mut connection)?,
            1 => {
                migrate_v1_to_v2(&mut connection)?;
                migrate_v2_to_v3(&mut connection)?;
                migrate_v3_to_v4(&mut connection)?;
                migrate_v4_to_v5(&mut connection)?;
                migrate_v5_to_v6(&mut connection)?;
            }
            2 => {
                migrate_v2_to_v3(&mut connection)?;
                migrate_v3_to_v4(&mut connection)?;
                migrate_v4_to_v5(&mut connection)?;
                migrate_v5_to_v6(&mut connection)?;
            }
            3 => {
                migrate_v3_to_v4(&mut connection)?;
                migrate_v4_to_v5(&mut connection)?;
                migrate_v5_to_v6(&mut connection)?;
            }
            4 => {
                migrate_v4_to_v5(&mut connection)?;
                migrate_v5_to_v6(&mut connection)?;
            }
            5 => migrate_v5_to_v6(&mut connection)?,
            SCHEMA_VERSION => validate_schema(&connection)?,
            other => return Err(StoreError::UnsupportedSchemaVersion(other)),
        }
        Ok(Self {
            connection,
            database_path,
        })
    }

    pub fn replace_collection(
        &mut self,
        snapshot: &InventorySnapshot,
        meta: &SnapshotMeta,
    ) -> Result<(), StoreError> {
        self.replace_collection_with_hook(snapshot, meta, None, || Ok(()))
    }

    pub fn load_collection(&self) -> Result<Collection, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT item_id, name, category, quantity, mastered, image_name, rank, max_rank, \
             equipped FROM inventory ORDER BY item_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Value>(0)?,
                row.get::<_, Value>(1)?,
                row.get::<_, Value>(2)?,
                row.get::<_, Value>(3)?,
                row.get::<_, Value>(4)?,
                row.get::<_, Value>(5)?,
                row.get::<_, Value>(6)?,
                row.get::<_, Value>(7)?,
                row.get::<_, Value>(8)?,
            ))
        })?;
        let raw_entries = rows.collect::<Result<Vec<_>, _>>()?;
        let entries = raw_entries
            .into_iter()
            .map(
                |(id, name, category, quantity, mastered, image_name, rank, max_rank, equipped)| {
                    let id = expect_text(id, "<unknown>", "item_id")?;
                    let name = expect_text(name, &id, "name")?;
                    let category = expect_text(category, &id, "category")?;
                    let quantity = expect_integer(quantity, &id, "quantity")?;
                    let mastered = expect_integer(mastered, &id, "mastered")?;
                    let image_name = expect_optional_text(image_name, &id, "image_name")?;
                    let rank = expect_optional_u32(rank, &id, "rank")?;
                    let max_rank = expect_optional_u32(max_rank, &id, "max_rank")?;
                    let equipped = expect_optional_u32(equipped, &id, "equipped")?;
                    let category = decode_category(&id, category)?;
                    let quantity = u32::try_from(quantity)
                        .map_err(|error| corrupt_row(&id, "quantity", error))?;
                    let mastered = match mastered {
                        0 => false,
                        1 => true,
                        value => {
                            return Err(corrupt_row(
                                &id,
                                "mastered",
                                format!("expected 0 or 1, found {value}"),
                            ));
                        }
                    };
                    let item_id = ItemId::new(id.clone())
                        .map_err(|error| corrupt_row(&id, "item_id", error))?;
                    let item = CatalogItem::new(item_id, name, category)
                        .map_err(|error| corrupt_row(&id, "name", error))?;
                    let item = match image_name {
                        Some(image_name) => item
                            .with_image_name(image_name)
                            .map_err(|error| corrupt_row(&id, "image_name", error))?,
                        None => item,
                    };
                    let entry = InventoryEntry::new(item, quantity)
                        .with_mastered(mastered)
                        .with_equipped(equipped);
                    Ok(match rank {
                        Some(rank) => entry.with_rank(rank, max_rank),
                        None => entry,
                    })
                },
            )
            .collect::<Result<Vec<_>, StoreError>>()?;
        let snapshot = InventorySnapshot::coherent(entries)?;
        let mut collection = Collection::default();
        collection.replace(snapshot);
        Ok(collection)
    }

    pub fn audit_count(&self) -> Result<u64, StoreError> {
        let count: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM snapshot_audit", [], |row| row.get(0))?;
        u64::try_from(count).map_err(|_| StoreError::IntegerOutOfRange(count))
    }

    pub fn latest_snapshot_meta(&self) -> Result<Option<SnapshotMeta>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT observed_at, game_build, source FROM snapshot_audit ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = statement.query([])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let persisted_observed_at: String = row.get(0)?;
        Ok(Some(SnapshotMeta::new(
            SnapshotInstant::parse_persisted(&persisted_observed_at)?,
            row.get(1)?,
            row.get(2)?,
        )?))
    }
}

fn initialize_schema(connection: &mut Connection) -> Result<(), StoreError> {
    let conflicting_tables: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name IN ('inventory', 'snapshot_audit')",
        [],
        |row| row.get(0),
    )?;
    if conflicting_tables != 0 {
        return Err(StoreError::Schema(
            "version 0 database contains conflicting inventory or snapshot_audit table".to_owned(),
        ));
    }

    let transaction = connection.transaction()?;
    transaction.execute_batch(SCHEMA_SQL)?;
    validate_schema(&transaction)?;
    transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    transaction.commit()?;
    Ok(())
}

/// Adds `image_name` as schema version 2 before the v3 migration runs.
fn migrate_v1_to_v2(connection: &mut Connection) -> Result<(), StoreError> {
    let transaction = connection.transaction()?;
    transaction.execute("ALTER TABLE inventory ADD COLUMN image_name TEXT", [])?;
    transaction.pragma_update(None, "user_version", 2)?;
    transaction.commit()?;
    Ok(())
}

/// Adds fusion rank. Existing rows remain unranked until the next sync.
fn migrate_v2_to_v3(connection: &mut Connection) -> Result<(), StoreError> {
    let transaction = connection.transaction()?;
    transaction.execute(
        "ALTER TABLE inventory ADD COLUMN rank INTEGER CHECK (rank IS NULL OR rank >= 0)",
        [],
    )?;
    transaction.execute(
        "ALTER TABLE inventory ADD COLUMN max_rank INTEGER CHECK (max_rank IS NULL OR max_rank >= 0)",
        [],
    )?;
    transaction.pragma_update(None, "user_version", 3)?;
    transaction.commit()?;
    Ok(())
}

/// Adds one row for the market token when no OS keyring is available. Authenticated calls reissue
/// tokens, so the schema prevents ambiguous duplicates.
fn migrate_v3_to_v4(connection: &mut Connection) -> Result<(), StoreError> {
    let transaction = connection.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE market_credential (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            token TEXT NOT NULL CHECK (length(trim(token)) > 0)
        );",
    )?;
    transaction.pragma_update(None, "user_version", 4)?;
    transaction.commit()?;
    Ok(())
}

/// Adds installed-copy counts. Existing rows remain unknown until the next sync.
fn migrate_v4_to_v5(connection: &mut Connection) -> Result<(), StoreError> {
    let transaction = connection.transaction()?;
    transaction.execute(
        "ALTER TABLE inventory ADD COLUMN equipped INTEGER CHECK (equipped IS NULL OR equipped >= 0)",
        [],
    )?;
    transaction.pragma_update(None, "user_version", 5)?;
    transaction.commit()?;
    Ok(())
}

/// Remove the legacy plaintext credential while scrubbing deleted table pages.
fn migrate_v5_to_v6(connection: &mut Connection) -> Result<(), StoreError> {
    connection.pragma_update(None, "secure_delete", true)?;
    // Serialize the version check with the migration. Another process may have upgraded
    // this database since the caller read the version.
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        5 => {
            transaction.execute("DROP TABLE market_credential", [])?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {}
        other => return Err(StoreError::UnsupportedSchemaVersion(other)),
    }
    validate_schema(&transaction)?;
    transaction.commit()?;
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
struct SchemaColumn {
    name: String,
    data_type: String,
    not_null: bool,
    primary_key_position: i64,
}

fn validate_schema(connection: &Connection) -> Result<(), StoreError> {
    validate_table(
        connection,
        "inventory",
        &[
            ("item_id", "TEXT", false, 1),
            ("name", "TEXT", true, 0),
            ("category", "TEXT", true, 0),
            ("quantity", "INTEGER", true, 0),
            ("mastered", "INTEGER", true, 0),
            ("image_name", "TEXT", false, 0),
            ("rank", "INTEGER", false, 0),
            ("max_rank", "INTEGER", false, 0),
            ("equipped", "INTEGER", false, 0),
        ],
    )?;
    validate_table(
        connection,
        "snapshot_audit",
        &[
            ("id", "INTEGER", false, 1),
            ("observed_at", "TEXT", true, 0),
            ("game_build", "TEXT", true, 0),
            ("source", "TEXT", true, 0),
            ("item_count", "INTEGER", true, 0),
        ],
    )?;
    validate_canonical_table(connection, "inventory")?;
    validate_canonical_table(connection, "snapshot_audit")?;
    validate_constraints(connection)
}

fn validate_canonical_table(
    connection: &Connection,
    table: &'static str,
) -> Result<(), StoreError> {
    let actual: Option<String> = connection.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    let expected = canonical_table_definition(table)?;
    if normalize_sql(actual.as_deref().unwrap_or_default()) != normalize_sql(expected) {
        return Err(StoreError::Schema(format!(
            "table {table} does not match the canonical schema constraint definition \
             (including NOT NULL, PK, CHECK, and AUTOINCREMENT requirements)"
        )));
    }
    Ok(())
}

fn canonical_table_definition(table: &'static str) -> Result<&'static str, StoreError> {
    let prefix = format!("createtable{table}(");
    SCHEMA_SQL
        .split(';')
        .find(|statement| normalize_sql(statement).starts_with(&prefix))
        .ok_or_else(|| {
            StoreError::Schema(format!(
                "canonical schema definition for table {table} is missing"
            ))
        })
}

fn normalize_sql(sql: &str) -> String {
    let mut normalized = String::with_capacity(sql.len());
    let mut characters = sql.chars().peekable();
    let mut in_string = false;
    while let Some(character) = characters.next() {
        if in_string {
            normalized.push(character);
            if character == '\'' {
                if characters.peek() == Some(&'\'') {
                    if let Some(escaped_quote) = characters.next() {
                        normalized.push(escaped_quote);
                    }
                } else {
                    in_string = false;
                }
            }
            continue;
        }

        match character {
            '\'' => {
                in_string = true;
                normalized.push(character);
            }
            '"' | '`' | '[' | ']' | ';' => {}
            character if character.is_ascii_whitespace() => {}
            character => normalized.push(character.to_ascii_lowercase()),
        }
    }
    normalized
}

fn validate_constraints(connection: &Connection) -> Result<(), StoreError> {
    connection.execute_batch("SAVEPOINT validate_schema_constraints")?;
    let validation = (|| {
        let probe_id = unused_probe_id(connection)?;
        require_rejected(
            connection,
            "inventory quantity >= 0 constraint",
            "INSERT INTO inventory (item_id, name, category, quantity, mastered) \
             VALUES (?1, 'Probe', 'weapon', -1, 0)",
            [&probe_id],
        )?;
        require_rejected(
            connection,
            "inventory mastered 0/1 constraint",
            "INSERT INTO inventory (item_id, name, category, quantity, mastered) \
             VALUES (?1, 'Probe', 'weapon', 0, 2)",
            [&probe_id],
        )?;
        for (label, observed_at, game_build, source, item_count) in [
            (
                "snapshot_audit observed_at nonblank constraint",
                " ",
                "build",
                "probe",
                0,
            ),
            (
                "snapshot_audit game_build nonblank constraint",
                "now",
                " ",
                "probe",
                0,
            ),
            (
                "snapshot_audit source nonblank constraint",
                "now",
                "build",
                " ",
                0,
            ),
            (
                "snapshot_audit item_count >= 0 constraint",
                "now",
                "build",
                "probe",
                -1,
            ),
        ] {
            require_rejected(
                connection,
                label,
                "INSERT INTO snapshot_audit (observed_at, game_build, source, item_count) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![observed_at, game_build, source, item_count],
            )?;
        }

        let insert_audit = "INSERT INTO snapshot_audit (observed_at, game_build, source, item_count) \
             VALUES ('now', 'build', 'schema-probe', 0)";
        connection.execute(insert_audit, [])?;
        let first_id = connection.last_insert_rowid();
        connection.execute("DELETE FROM snapshot_audit WHERE id = ?1", [first_id])?;
        connection.execute(insert_audit, [])?;
        let second_id = connection.last_insert_rowid();
        if second_id <= first_id {
            return Err(StoreError::Schema(
                "snapshot_audit id is missing AUTOINCREMENT semantics".to_owned(),
            ));
        }
        Ok(())
    })();
    let cleanup = connection.execute_batch(
        "ROLLBACK TO validate_schema_constraints; RELEASE validate_schema_constraints",
    );
    match (validation, cleanup) {
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn unused_probe_id(connection: &Connection) -> Result<String, StoreError> {
    for suffix in 0_u16..1024 {
        let candidate = format!("__local_store_schema_probe_{suffix}__");
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM inventory WHERE item_id = ?1)",
            [&candidate],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(candidate);
        }
    }
    Err(StoreError::Schema(
        "could not allocate a temporary inventory ID for constraint validation".to_owned(),
    ))
}

fn require_rejected<P>(
    connection: &Connection,
    label: &str,
    sql: &str,
    params: P,
) -> Result<(), StoreError>
where
    P: rusqlite::Params,
{
    if connection.execute(sql, params).is_ok() {
        return Err(StoreError::Schema(format!(
            "required constraint is missing: {label}"
        )));
    }
    Ok(())
}

fn validate_table(
    connection: &Connection,
    table: &'static str,
    expected: &[(&str, &str, bool, i64)],
) -> Result<(), StoreError> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let actual = statement
        .query_map([], |row| {
            Ok(SchemaColumn {
                name: row.get(1)?,
                data_type: row.get(2)?,
                not_null: row.get::<_, i64>(3)? != 0,
                primary_key_position: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let expected = expected
        .iter()
        .map(
            |(name, data_type, not_null, primary_key_position)| SchemaColumn {
                name: (*name).to_owned(),
                data_type: (*data_type).to_owned(),
                not_null: *not_null,
                primary_key_position: *primary_key_position,
            },
        )
        .collect::<Vec<_>>();
    if actual != expected {
        return Err(StoreError::Schema(format!(
            "table {table} has incompatible columns: expected {expected:?}, found {actual:?}"
        )));
    }
    Ok(())
}

fn encode_category(category: Category) -> Result<String, StoreError> {
    match serde_json::to_value(category)? {
        serde_json::Value::String(wire) => Ok(wire),
        other => Err(StoreError::Schema(format!(
            "category serializer produced non-string value {other}"
        ))),
    }
}

fn decode_category(item_id: &str, wire: String) -> Result<Category, StoreError> {
    serde_json::from_value(serde_json::Value::String(wire))
        .map_err(|error| corrupt_row(item_id, "category", error))
}

fn expect_text(value: Value, item_id: &str, field: &'static str) -> Result<String, StoreError> {
    match value {
        Value::Text(value) => Ok(value),
        other => Err(corrupt_row(
            item_id,
            field,
            format!("expected TEXT, found {:?}", other.data_type()),
        )),
    }
}

/// A stored count that may be absent: a rank or ceiling the row has none of, or an equipped count
/// no read established.
fn expect_optional_u32(
    value: Value,
    item_id: &str,
    field: &'static str,
) -> Result<Option<u32>, StoreError> {
    match value {
        Value::Null => Ok(None),
        Value::Integer(value) => u32::try_from(value)
            .map(Some)
            .map_err(|error| corrupt_row(item_id, field, error)),
        other => Err(corrupt_row(
            item_id,
            field,
            format!("expected INTEGER or NULL, found {:?}", other.data_type()),
        )),
    }
}

fn expect_optional_text(
    value: Value,
    item_id: &str,
    field: &'static str,
) -> Result<Option<String>, StoreError> {
    match value {
        Value::Null => Ok(None),
        Value::Text(value) => Ok(Some(value)),
        other => Err(corrupt_row(
            item_id,
            field,
            format!("expected TEXT or NULL, found {:?}", other.data_type()),
        )),
    }
}

fn expect_integer(value: Value, item_id: &str, field: &'static str) -> Result<i64, StoreError> {
    match value {
        Value::Integer(value) => Ok(value),
        other => Err(corrupt_row(
            item_id,
            field,
            format!("expected INTEGER, found {:?}", other.data_type()),
        )),
    }
}

fn corrupt_row(item_id: &str, field: &'static str, detail: impl std::fmt::Display) -> StoreError {
    StoreError::CorruptRow {
        item_id: item_id.to_owned(),
        field,
        detail: detail.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database_with(sql: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("malformed.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(sql).unwrap();
        drop(connection);
        (directory, path)
    }

    fn snapshot(quantity: u32) -> InventorySnapshot {
        let item = CatalogItem::new(ItemId::new("lex").unwrap(), "Lex", Category::Weapon).unwrap();
        InventorySnapshot::coherent(vec![InventoryEntry::new(item, quantity)]).unwrap()
    }

    #[test]
    fn persisted_epoch_and_rfc_3339_rows_load_as_the_same_instant() {
        let expected = SnapshotInstant::from_unix_seconds(1_785_492_000).unwrap();

        for observed_at in ["1785492000", "2026-07-31T10:00:00Z"] {
            let store = SqliteStore::in_memory().unwrap();
            store
                .connection
                .execute(
                    "INSERT INTO snapshot_audit (observed_at, game_build, source, item_count) \
                     VALUES (?1, 'build', 'fixture', 0)",
                    [observed_at],
                )
                .unwrap();

            assert_eq!(
                store.latest_snapshot_meta().unwrap().unwrap().observed_at(),
                expected
            );
        }
    }
    #[test]
    fn rfc_3339_parser_rejects_impossible_calendar_values() {
        for value in [
            "2026-02-29T10:00:00Z",
            "2026-04-31T10:00:00Z",
            "2026-07-31T10:00Z",
            "2026-07-31T10:00:00.Z",
            "2026-07-31T10:00:60Z",
        ] {
            assert!(matches!(
                SnapshotInstant::parse_rfc_3339(value),
                Err(StoreError::InvalidSnapshotTime(_))
            ));
        }
        assert_eq!(
            SnapshotInstant::parse_rfc_3339("2024-02-29T10:00:00.482Z")
                .unwrap()
                .unix_seconds(),
            1_709_200_800
        );
    }

    #[test]
    fn failed_insert_rolls_back_delete_and_audit() {
        let mut store = SqliteStore::in_memory().unwrap();
        store
            .replace_collection(&snapshot(3), &SnapshotMeta::fake("before").unwrap())
            .unwrap();
        store
            .connection
            .execute_batch(
                "CREATE TRIGGER reject_inventory BEFORE INSERT ON inventory \
                 BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
            )
            .unwrap();

        assert!(
            store
                .replace_collection(&snapshot(1), &SnapshotMeta::fake("after").unwrap())
                .is_err()
        );
        assert_eq!(
            store
                .load_collection()
                .unwrap()
                .quantity(&ItemId::new("lex").unwrap()),
            3
        );
        assert_eq!(store.audit_count().unwrap(), 1);
    }

    #[test]
    fn failure_immediately_after_delete_rolls_back_snapshot_and_audit() {
        let mut store = SqliteStore::in_memory().unwrap();
        store
            .replace_collection(&snapshot(3), &SnapshotMeta::fake("before").unwrap())
            .unwrap();

        assert!(
            store
                .replace_collection_with_hook(
                    &snapshot(1),
                    &SnapshotMeta::fake("after").unwrap(),
                    None,
                    || Err(StoreError::InvalidMetadata),
                )
                .is_err()
        );
        assert_eq!(
            store
                .load_collection()
                .unwrap()
                .quantity(&ItemId::new("lex").unwrap()),
            3
        );
        assert_eq!(store.audit_count().unwrap(), 1);
    }

    #[test]
    fn corrupt_category_and_integer_rows_return_errors() {
        let store = SqliteStore::in_memory().unwrap();
        store
            .connection
            .execute(
                "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES ('bad', 'Bad', 'unknown', 1, 0, NULL)",
                [],
            )
            .unwrap();
        let error = store.load_collection().unwrap_err().to_string();
        assert!(error.contains("bad"));
        assert!(error.contains("category"));

        store
            .connection
            .execute("DELETE FROM inventory", [])
            .unwrap();
        store
            .connection
            .execute(
                "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES ('huge', 'Huge', 'weapon', ?1, 0, NULL)",
                [i64::MAX],
            )
            .unwrap();
        let error = store.load_collection().unwrap_err().to_string();
        assert!(error.contains("huge"));
        assert!(error.contains("quantity"));
    }

    #[test]
    fn corrupt_blank_domain_fields_return_errors() {
        for (id, name) in [(" ", "Bad"), ("bad", "\t")] {
            let store = SqliteStore::in_memory().unwrap();
            store
                .connection
                .execute(
                    "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES (?1, ?2, 'weapon', 1, 0, NULL)",
                    params![id, name],
                )
                .unwrap();
            let error = store.load_collection().unwrap_err().to_string();
            assert!(error.contains("item_id") || error.contains("name"));
        }
    }

    #[test]
    fn corrupt_mastered_integer_has_row_and_field_context() {
        for value in [2, -1] {
            let store = SqliteStore::in_memory().unwrap();
            store
                .connection
                .pragma_update(None, "ignore_check_constraints", true)
                .unwrap();
            store
                .connection
                .execute(
                    "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES ('lex', 'Lex', 'weapon', 1, ?1, NULL)",
                    [value],
                )
                .unwrap();

            let error = store.load_collection().unwrap_err().to_string();
            assert!(error.contains("lex"));
            assert!(error.contains("mastered"));
        }
    }

    #[test]
    fn corrupt_sqlite_value_types_have_row_and_field_context() {
        for (column, sql) in [
            (
                "quantity",
                "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES ('lex', 'Lex', 'weapon', X'01', 0, NULL)",
            ),
            (
                "name",
                "INSERT INTO inventory (item_id, name, category, quantity, mastered, image_name) VALUES ('lex', X'01', 'weapon', 1, 0, NULL)",
            ),
        ] {
            let store = SqliteStore::in_memory().unwrap();
            store.connection.execute(sql, []).unwrap();

            let error = store.load_collection().unwrap_err().to_string();
            assert!(error.contains("lex"));
            assert!(error.contains(column));
        }
    }

    #[test]
    fn version_zero_database_with_conflicting_table_is_rejected() {
        let (_directory, path) = database_with("CREATE TABLE inventory (wrong TEXT);");

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("inventory"));
    }

    #[test]
    fn version_one_database_missing_required_table_is_rejected_at_open() {
        let (_directory, path) = database_with(
            "CREATE TABLE inventory (
                item_id TEXT PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL,
                quantity INTEGER NOT NULL, mastered INTEGER NOT NULL
             );
             PRAGMA user_version = 1;",
        );

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("snapshot_audit"));
    }

    #[test]
    fn version_one_database_with_incompatible_column_is_rejected_at_open() {
        let (_directory, path) = database_with(
            "CREATE TABLE inventory (
                item_id TEXT PRIMARY KEY, name TEXT, category TEXT NOT NULL,
                quantity INTEGER NOT NULL, mastered INTEGER NOT NULL
             );
             CREATE TABLE snapshot_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT, observed_at TEXT NOT NULL,
                game_build TEXT NOT NULL, source TEXT NOT NULL, item_count INTEGER NOT NULL
             );
             PRAGMA user_version = 1;",
        );

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("name"));
    }

    #[test]
    fn version_one_database_with_missing_checks_is_rejected_at_open() {
        let (_directory, path) = database_with(
            "CREATE TABLE inventory (
                item_id TEXT PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL,
                quantity INTEGER NOT NULL, mastered INTEGER NOT NULL
             );
             CREATE TABLE snapshot_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT, observed_at TEXT NOT NULL,
                game_build TEXT NOT NULL, source TEXT NOT NULL, item_count INTEGER NOT NULL
             );
             PRAGMA user_version = 1;",
        );

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("constraint"));
    }

    #[test]
    fn version_one_database_without_audit_autoincrement_is_rejected_at_open() {
        let (_directory, path) = database_with(
            "CREATE TABLE inventory (
                item_id TEXT PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL,
                quantity INTEGER NOT NULL CHECK (quantity >= 0),
                mastered INTEGER NOT NULL CHECK (mastered IN (0, 1))
             );
             CREATE TABLE snapshot_audit (
                id INTEGER PRIMARY KEY,
                observed_at TEXT NOT NULL CHECK (length(trim(observed_at)) > 0),
                game_build TEXT NOT NULL CHECK (length(trim(game_build)) > 0),
                source TEXT NOT NULL CHECK (length(trim(source)) > 0),
                item_count INTEGER NOT NULL CHECK (item_count >= 0)
             );
             PRAGMA user_version = 1;",
        );

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("AUTOINCREMENT"));
    }

    #[test]
    fn version_one_database_with_probe_shaped_weaker_checks_is_rejected() {
        let (_directory, path) = database_with(
            "CREATE TABLE inventory (
                item_id TEXT PRIMARY KEY, name TEXT NOT NULL, category TEXT NOT NULL,
                quantity INTEGER NOT NULL CHECK (quantity != -1),
                mastered INTEGER NOT NULL CHECK (mastered != 2)
             );
             CREATE TABLE snapshot_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                observed_at TEXT NOT NULL CHECK (observed_at != ' '),
                game_build TEXT NOT NULL CHECK (game_build != ' '),
                source TEXT NOT NULL CHECK (source != ' '),
                item_count INTEGER NOT NULL CHECK (item_count != -1)
             );
             PRAGMA user_version = 1;",
        );

        let error = SqliteStore::open(&path).err().unwrap().to_string();
        assert!(error.contains("schema"));
        assert!(error.contains("canonical"));
    }
}
