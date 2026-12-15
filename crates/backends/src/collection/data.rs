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
