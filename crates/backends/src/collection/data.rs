use super::*;
use local_store::{HistoryChanges, StoreError, StoredHistory};
use runtime::data::merge::{self, Plan, Stored};
use runtime::data::{BalanceSample, DataSlice, History, ImportReport, RelicOpening, Trade};

const NOT_IMPORTED: &str = "the import could not be saved, so nothing was changed";
const NOT_BACKED_UP: &str =
    "the history could not be backed up before the import, so nothing was changed";

fn require_private(this: &LiveInventory) -> Result<(), BackendError> {
    if this.account_storage_is_private() {
        Ok(())
    } else {
        Err(BackendError::Refused(
            "private account storage is unavailable",
        ))
    }
}

pub(super) fn load_data(this: &LiveInventory) -> Result<DataSlice, BackendError> {
    require_private(this)?;
    let saved_copy = this.saved_copy.clone();
    this.store
        .call(move |store| {
            let mut history = decode(store.load_history()?);
            if history.has_old_keys() {
                // Once per database: older versions put the trade, partner included, in the key.
                store.update_history(|stored| {
                    let decoded = decode(stored);
                    let used: std::collections::HashSet<String> = decoded
                        .trades
                        .iter()
                        .map(|t| t.id.clone())
                        .chain(decoded.relics.iter().map(|r| r.id.clone()))
                        .collect();
                    let mut identities = decoded
                        .legacy_keys()
                        .map(|(kind, id)| (kind, id.as_bytes().to_vec()))
                        .collect::<Vec<_>>()
                        .into_iter();
                    let mut next = || {
                        let Some(key) = &saved_copy else {
                            return random_hex();
                        };
                        let (kind, identity) = identities.next().ok_or(StoreError::Rejected(
                            "legacy history identity is unavailable",
                        ))?;
                        for counter in 0u64.. {
                            let mut context = ring::hmac::Context::with_key(key);
                            context.update(b"voidview legacy event id v2\0");
                            context.update(kind);
                            context.update(&identity);
                            context.update(&counter.to_be_bytes());
                            let digest = context.sign();
                            let mut bytes = [0; 16];
                            bytes.copy_from_slice(&digest.as_ref()[..16]);
                            let id = format!("{:032x}", u128::from_be_bytes(bytes));
                            if ["manual:", "import:", "import-relic:"]
                                .iter()
                                .all(|prefix| !used.contains(&format!("{prefix}{id}")))
                            {
                                return Ok(id);
                            }
                        }
                        Err(StoreError::Rejected(
                            "legacy history identity is unavailable",
                        ))
                    };
                    let plan = merge::merge(decoded, History::default(), &mut next)?;
                    Ok((encode(plan)?, ()))
                })?;
                history = decode(store.load_history()?);
            }
            let mut balances: Vec<_> = history
                .balances
                .into_iter()
                .map(|(_, sample)| sample)
                .collect();
            if balances.is_empty() {
                balances.extend(estimated_balance(store)?);
            }
            Ok::<_, StoreError>(DataSlice {
                balances,
                relics: history.relics,
                trades: history.trades,
                ..Default::default()
            })
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNREADABLE, error)))
}

/// The resources a saved inventory shows, for a profile that has no balance history yet.
fn estimated_balance(store: &SqliteStore) -> Result<Option<BalanceSample>, StoreError> {
    let (collection, meta, _) = store.load_collection_with_audit()?;
    let Some(meta) = meta else { return Ok(None) };
    let find = |path| {
        collection
            .entries()
            .find(|row| row.item.id.as_str() == path)
            .map(|row| u64::from(row.quantity))
    };
    let sample = BalanceSample {
        at: u64::try_from(meta.observed_at().unix_seconds()).unwrap_or_default(),
        ducats: find("/Lotus/Types/Items/MiscItems/PrimeBucks"),
        aya: find("/Lotus/Types/Items/MiscItems/SchismKey"),
        vitus: find("/Lotus/Types/Items/MiscItems/Elitium"),
        estimated: true,
        ..Default::default()
    };
    let known = sample.ducats.is_some() || sample.aya.is_some() || sample.vitus.is_some();
    Ok(known.then_some(sample))
}

/// Stored rows as the planner sees them. Unreadable ones are left alone in the database.
fn decode(stored: StoredHistory) -> Stored {
    Stored {
        trades: stored
            .trades
            .into_iter()
            .filter_map(|row| {
                let trade: Trade = serde_json::from_slice(&row.body).ok()?;
                Some(Trade {
                    id: row.key,
                    ..trade
                })
            })
            .collect(),
        relics: stored
            .relics
            .into_iter()
            .filter_map(|row| {
                Some(RelicOpening {
                    at: serde_json::from_slice(&row.body).ok()?,
                    id: row.key,
                })
            })
            .collect(),
        balances: stored
            .balances
            .into_iter()
            .filter_map(|row| Some((row.revision, serde_json::from_slice(&row.body).ok()?)))
            .collect(),
    }
}

/// The id is stored as the key alone, and a relic body is just its time.
fn encode(plan: Plan) -> Result<HistoryChanges, StoreError> {
    fn body(value: &impl serde::Serialize) -> Result<Vec<u8>, StoreError> {
        serde_json::to_vec(value).map_err(|_| StoreError::Rejected("a row could not be encoded"))
    }
    let mut changes = HistoryChanges::default();
    for change in plan.trades {
        changes.trades.push(local_store::EventChange {
            replaces: change.replaces,
            body: body(&change.event)?,
            key: change.event.id,
        });
    }
    for change in plan.relics {
        changes.relics.push(local_store::EventChange {
            replaces: change.replaces,
            body: body(&change.event.at)?,
            key: change.event.id,
        });
    }
    for change in plan.balances {
        changes.balances.push(local_store::BalanceChange {
            revision: change.revision,
            body: body(&change.sample)?,
        });
    }
    Ok(changes)
}

fn random_hex() -> Result<String, StoreError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| StoreError::Rejected("the system has no random numbers"))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

pub(super) fn record_data_trade(this: &LiveInventory, trade: Trade) -> Result<bool, BackendError> {
    record(this, move |stored| {
        if trade.id.is_empty() {
            return merge::add_manual(stored, trade, random_hex);
        }
        let history = History {
            trades: vec![trade],
            ..Default::default()
        };
        merge::merge(stored, history, random_hex)
    })
}

pub(super) fn record_data_relic(
    this: &LiveInventory,
    opening: RelicOpening,
) -> Result<bool, BackendError> {
    record(this, move |stored| {
        let history = History {
            relics: vec![opening],
            ..Default::default()
        };
        merge::merge(stored, history, random_hex)
    })
}

/// Save one event by the rules of an import, so it can also complete an imported copy of itself.
fn record(
    this: &LiveInventory,
    plan: impl FnOnce(Stored) -> Result<Plan, StoreError> + Send + 'static,
) -> Result<bool, BackendError> {
    require_private(this)?;
    this.store
        .call(move |store| {
            store.update_history(|stored| {
                let plan = plan(decode(stored))?;
                let changed = plan.report.changed();
                Ok((encode(plan)?, changed))
            })
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))
}

pub(super) fn remove_manual_trade(this: &LiveInventory, id: String) -> Result<bool, BackendError> {
    require_private(this)?;
    this.store
        .call(move |store| store.remove_manual_trade(&id))
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))
}

pub(super) fn preview_history(
    this: &LiveInventory,
    path: PathBuf,
) -> Result<(runtime::data::HistoryFile, ImportReport), BackendError> {
    require_private(this)?;
    let file = super::history_transfer::read(&path)?;
    let incoming = file.clone().into_history();
    let report = this
        .store
        .call(move |store| {
            let stored = store.load_history()?;
            merge::merge(decode(stored), incoming, random_hex).map(|plan| plan.report)
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNREADABLE, error)))?;
    Ok((file, report))
}

pub(super) fn import_history(
    this: &LiveInventory,
    history: History,
) -> Result<ImportReport, BackendError> {
    require_private(this)?;
    if let Some(database) = &this.account_database
        && !local_store::import_backup_files(database)
            .iter()
            .all(|file| platform::paths::account_database_is_private(file))
    {
        return Err(BackendError::Store(NOT_BACKED_UP.into()));
    }
    this.store
        .call(move |store| {
            store.update_history_with_backup(|stored| {
                let plan = merge::merge(decode(stored), history, random_hex)?;
                let report = plan.report;
                Ok((encode(plan)?, report))
            })
        })
        .map_err(store_call_error)?
        .map_err(|error| {
            let message = match error {
                StoreError::Backup(_) => NOT_BACKED_UP,
                _ => NOT_IMPORTED,
            };
            BackendError::Store(BackendIssue::with_source(message, error))
        })
}
pub(super) fn save_rivens(
    this: &LiveInventory,
    snapshot: runtime::rivens::SavedRivens,
) -> Result<(), BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Store(
            "saved Rivens could not be written".into(),
        ));
    }
    let bytes = serde_json::to_vec(&snapshot)
        .map_err(|_| BackendError::Store("saved Rivens could not be encoded".into()))?;
    this.store
        .call(move |store| {
            store.save_rivens_validated(snapshot.revision, snapshot.complete, &bytes, |old| {
                serde_json::from_slice::<runtime::rivens::SavedRivens>(old)
                    .is_ok_and(|saved| saved.is_valid())
            })
        })
        .map_err(store_call_error)?
        .map_err(|_| BackendError::Store("saved Rivens could not be written".into()))
}

pub(super) fn save_accepted_inventory(
    this: &LiveInventory,
    snapshot: runtime::collection::InventorySnapshot,
    meta: SnapshotMeta,
    facts: Option<warframe_acquisition::MasteryFacts>,
    revision: u64,
) -> Result<bool, BackendError> {
    let private = this.account_storage_is_private();
    let sample = facts.as_ref().filter(|_| private).and_then(|facts| {
        let b = facts.balances();
        let sample = BalanceSample {
            at: u64::try_from(meta.observed_at().unix_seconds()).ok()?,
            platinum: b.platinum,
            credits: b.credits,
            endo: b.endo,
            ducats: b.ducats,
            aya: b.aya,
            vitus: b.vitus,
            trades_remaining: b.trades_remaining,
            estimated: false,
        };
        (sample.platinum.is_some()
            || sample.credits.is_some()
            || sample.endo.is_some()
            || sample.ducats.is_some()
            || sample.aya.is_some()
            || sample.vitus.is_some()
            || sample.trades_remaining.is_some())
        .then(|| serde_json::to_vec(&sample).ok())
        .flatten()
    });
    let facts = facts.filter(|_| private).and_then(saved_facts::encode);
    let account_saved = facts.is_some();
    this.store
        .call(move |store| {
            store.replace_collection_with_history_ordered(
                &snapshot,
                &meta,
                facts.as_ref().map(|(base, extended, extra)| {
                    (base.as_slice(), extended.as_deref(), extra.as_deref())
                }),
                revision,
                sample.as_deref(),
            )
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))?;
    Ok(account_saved)
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
