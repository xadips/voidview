use super::*;

pub(super) fn load_data(this: &LiveInventory) -> Result<runtime::data::DataSlice, BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Refused(
            "private account storage is unavailable",
        ));
    }
    this.store
        .call(|store| {
            let mut balances: Vec<runtime::data::BalanceSample> = store
                .load_balance_history()?
                .into_iter()
                .filter_map(|row| serde_json::from_slice(&row).ok())
                .collect();
            if balances.is_empty() {
                let (collection, meta, _) = store.load_collection_with_audit()?;
                if let Some(meta) = meta {
                    let find = |path| {
                        collection
                            .entries()
                            .find(|row| row.item.id.as_str() == path)
                            .map(|row| u64::from(row.quantity))
                    };
                    let sample = runtime::data::BalanceSample {
                        at: u64::try_from(meta.observed_at().unix_seconds()).unwrap_or_default(),
                        ducats: find("/Lotus/Types/Items/MiscItems/PrimeBucks"),
                        aya: find("/Lotus/Types/Items/MiscItems/SchismKey"),
                        vitus: find("/Lotus/Types/Items/MiscItems/Elitium"),
                        ..Default::default()
                    };
                    if sample.ducats.is_some() || sample.aya.is_some() || sample.vitus.is_some() {
                        balances.push(sample);
                    }
                }
            }
            let relics = store
                .load_data_events("relic")?
                .into_iter()
                .filter_map(|row| serde_json::from_slice(&row).ok())
                .collect();
            let trades = store
                .load_data_events("trade")?
                .into_iter()
                .filter_map(|row| serde_json::from_slice(&row).ok())
                .collect();
            Ok::<_, local_store::StoreError>(runtime::data::DataSlice {
                balances,
                relics,
                trades,
                ..Default::default()
            })
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNREADABLE, error)))
}

pub(super) fn record_data_trade(
    this: &LiveInventory,
    key: String,
    trade: runtime::data::Trade,
) -> Result<bool, BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Refused(
            "private account storage is unavailable",
        ));
    }
    let body = serde_json::to_vec(&trade).map_err(|_| BackendError::Refused("invalid trade"))?;
    this.store
        .call(move |store| store.insert_data_event("trade", &key, &body))
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))
}

pub(super) fn record_data_relic(
    this: &LiveInventory,
    key: String,
    at: u64,
) -> Result<bool, BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Refused(
            "private account storage is unavailable",
        ));
    }
    let body = serde_json::to_vec(&at).map_err(|_| BackendError::Refused("invalid opening"))?;
    this.store
        .call(move |store| store.insert_data_event("relic", &key, &body))
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))
}

pub(super) fn remove_manual_trade(
    this: &LiveInventory,
    trade: runtime::data::Trade,
) -> Result<bool, BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Refused(
            "private account storage is unavailable",
        ));
    }
    let body = serde_json::to_vec(&trade).map_err(|_| BackendError::Refused("invalid trade"))?;
    this.store
        .call(move |store| store.remove_manual_trade(&body))
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))
}

pub(super) fn import_data(
    this: &LiveInventory,
    trades: Vec<runtime::data::Trade>,
    relics: Vec<u64>,
    balances: Vec<runtime::data::BalanceSample>,
) -> Result<bool, BackendError> {
    if !this.account_storage_is_private() {
        return Err(BackendError::Refused(
            "private account storage is unavailable",
        ));
    }
    this.store
        .call(move |store| -> Result<(), local_store::StoreError> {
            use std::collections::HashMap;

            // An exported trade carries no event key, so deduplicate by its canonical
            // body (with multiplicity): the n-th identical imported copy is new only
            // when this profile holds fewer than n copies already.
            let mut existing_trades: HashMap<String, u64> = HashMap::new();
            for body in store.load_data_events("trade")? {
                let key = serde_json::from_slice::<runtime::data::Trade>(&body)
                    .map(|trade| serde_json::to_string(&trade).unwrap_or_default())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&body).into_owned());
                *existing_trades.entry(key).or_insert(0) += 1;
            }
            let mut occurrence: HashMap<String, u64> = HashMap::new();
            let mut events: Vec<(String, String, Vec<u8>)> = Vec::new();
            for trade in &trades {
                let Ok(body) = serde_json::to_vec(trade) else {
                    continue;
                };
                let canonical = String::from_utf8_lossy(&body).into_owned();
                let seen = occurrence.entry(canonical.clone()).or_insert(0);
                let index = *seen;
                *seen += 1;
                if index < existing_trades.get(&canonical).copied().unwrap_or(0) {
                    continue;
                }
                let key = if trade.source == "manual" {
                    format!("manual:{canonical}")
                } else {
                    format!("import:{index}:{canonical}")
                };
                events.push(("trade".to_owned(), key, body));
            }
            let mut existing_relics: HashMap<u64, u64> = HashMap::new();
            for body in store.load_data_events("relic")? {
                if let Ok(at) = serde_json::from_slice::<u64>(&body) {
                    *existing_relics.entry(at).or_insert(0) += 1;
                }
            }
            let mut relic_occurrence: HashMap<u64, u64> = HashMap::new();
            for at in &relics {
                let seen = relic_occurrence.entry(*at).or_insert(0);
                let index = *seen;
                *seen += 1;
                if index < existing_relics.get(at).copied().unwrap_or(0) {
                    continue;
                }
                let Ok(body) = serde_json::to_vec(at) else {
                    continue;
                };
                events.push((
                    "relic".to_owned(),
                    format!("import-relic:{at}:{index}"),
                    body,
                ));
            }
            store.insert_data_events(&events)?;
            let mut sorted = balances;
            sorted.sort_by_key(|sample| sample.at);
            let bodies: Vec<Vec<u8>> = sorted
                .iter()
                .filter_map(|sample| serde_json::to_vec(sample).ok())
                .collect();
            store.insert_balance_history(&bodies)?;
            Ok(())
        })
        .map_err(store_call_error)?
        .map_err(|error| BackendError::Store(BackendIssue::with_source(STORE_UNWRITABLE, error)))?;
    Ok(true)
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
        let sample = runtime::data::BalanceSample {
            at: u64::try_from(meta.observed_at().unix_seconds()).ok()?,
            platinum: b.platinum,
            credits: b.credits,
            endo: b.endo,
            ducats: b.ducats,
            aya: b.aya,
            vitus: b.vitus,
            trades_remaining: b.trades_remaining,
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
