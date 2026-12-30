//! Applies market worker results without moving I/O onto the core thread.
use super::{
    Account, Arc, AtomicBool, AtomicU64, BackendHealth, Ctx, Event, Failure, Finished, HealthState,
    IntentError, IntentId, LinkState, MarketError, MarketState, NO_ACCOUNT, Ordering, Outcome,
    PanicScope, Presence, PresenceConnect, PresenceLink, Ticket, degraded, market_failure,
    mutation_outcome,
};

pub(crate) fn on_event(state: &mut MarketState, event: Event, ctx: &mut Ctx<'_>) {
    match event.0 {
        Finished::PresenceRetired { failed } => on_presence_retired(state, failed),
        Finished::Panicked {
            intent,
            name,
            scope,
            initial_generation,
            linked,
            order,
            read_seq,
        } => on_panicked(
            state,
            ctx,
            PanicEvent {
                intent,
                name,
                scope,
                initial_generation,
                linked,
                order,
                read_seq,
            },
        ),
        Finished::Status {
            intent,
            generation,
            result,
        } => on_status(state, ctx, intent, generation, result),
        Finished::Linked {
            intent,
            result,
            initial_generation,
            attempted_generation,
        } => on_linked(
            state,
            ctx,
            intent,
            result,
            initial_generation,
            attempted_generation,
        ),
        Finished::Read {
            intent,
            ticket,
            recover_identity,
            result,
        } => on_read(state, ctx, intent, ticket, recover_identity, result),
        Finished::Written {
            intent,
            generation,
            order,
            result,
        } => on_written(state, ctx, intent, generation, order, result),
        Finished::SignedOut {
            intent,
            generation,
            result,
        } => on_signed_out(state, ctx, intent, generation, result),
        Finished::Connected {
            intent,
            epoch,
            generation,
            initial,
            result,
        } => on_connected(state, ctx, intent, epoch, generation, initial, result),
        Finished::Watched {
            epoch,
            link_id,
            committed,
        } => on_watched(state, ctx, epoch, link_id, committed),
    }
    state.apply_missing_credential();
}

fn on_presence_retired(state: &mut MarketState, failed: Vec<Arc<dyn PresenceLink>>) {
    state.retirement_count = state.retirement_count.saturating_sub(1);
    if !failed.is_empty() {
        state.retiring.extend(failed);
        state.retirement_failed = true;
    }
}

struct PanicEvent {
    intent: Option<IntentId>,
    name: &'static str,
    scope: PanicScope,
    initial_generation: u64,
    linked: Arc<AtomicBool>,
    order: Option<String>,
    read_seq: Option<u64>,
}

fn on_panicked(state: &mut MarketState, ctx: &mut Ctx<'_>, event: PanicEvent) {
    let PanicEvent {
        intent,
        name,
        scope,
        initial_generation,
        linked,
        order,
        read_seq,
    } = event;
    if name == "market-presence-connect"
        && let PanicScope::Presence { epoch, .. } = &scope
    {
        state.connecting.remove(epoch);
    }
    let mutation_result = intent.and_then(|intent| state.shared.take_write_result(intent));
    if let Some(intent) = intent {
        state.shared.take_partial_batch(intent);
        state.shared.take_stale_batch(intent);
        if state.writing_sales.remove(&intent) {
            // A panic can happen after network admission and before a result is recorded.
            state.sale_stock_lost = true;
        }
    }
    if let Some(intent) = intent {
        state.release_write(order, intent);
    }
    let (current, generation) = match scope {
        PanicScope::Credential(generation) => {
            let generation = generation.load(Ordering::SeqCst);
            (generation == state.shared.generation(), generation)
        }
        PanicScope::Presence {
            epoch,
            link_id,
            generation,
        } => {
            let owns_link = epoch == state.shared.presence_epoch()
                && link_id.is_none_or(|id| id == state.presence.link_id);
            let current_generation =
                generation.is_none_or(|generation| generation == state.shared.generation());
            if owns_link && !current_generation {
                // Retire the still-owned socket even though its health result is stale.
                state.release_presence();
            }
            (owns_link && current_generation, initial_generation)
        }
    };
    if !current {
        if let Some(intent) = intent {
            ctx.complete(
                intent,
                mutation_result.map_or(Outcome::Failed(IntentError::Cancelled), mutation_outcome),
            );
        }
        return;
    }
    if read_seq.is_some_and(|seq| seq < state.min_seq) {
        if let Some(intent) = intent {
            ctx.complete(intent, Outcome::Failed(IntentError::WorkerPanicked));
        }
        return;
    }
    if name == "market-write" {
        // The mutation may have succeeded before its follow-up read panicked.
        state.min_seq = state.next_seq;
        state.orders = None;
        state.fetched_at = None;
    }
    if name == "market-sign-out" && state.clearing == Some(generation) {
        state.clearing = None;
        state.clear_failed = true;
    }
    if name == "market-presence" || name == "market-presence-connect" {
        state.release_presence();
    }
    if matches!(name, "market-sign-in" | "market-link") && generation != initial_generation {
        state.clearing = None;
        state.clear_account();
        if linked.load(Ordering::SeqCst) {
            state.account_generation = Some(generation);
            state.signed_out = false;
            state.link = LinkState::Linked;
            state.min_seq = state.next_seq;
        } else {
            state.invalidate_unconfirmed_credential();
        }
    }
    ctx.update_health(|health| {
        health.market =
            BackendHealth::new(HealthState::Failed, "The market worker failed unexpectedly");
    });
    if let Some(intent) = intent {
        ctx.complete(
            intent,
            mutation_result.map_or(
                Outcome::Failed(IntentError::WorkerPanicked),
                mutation_outcome,
            ),
        );
    }
}

fn on_status(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    generation: u64,
    result: Result<bool, MarketError>,
) {
    let generation = if matches!(result, Ok(false)) {
        state.shared.missing_epoch(generation).unwrap_or(generation)
    } else {
        generation
    };
    if matches!(result, Ok(false)) && generation == state.shared.generation() {
        state.account_generation = Some(generation);
        state.identity_recovery_attempted = false;
    }
    let outcome = match result {
        _ if generation != state.shared.generation() => Outcome::Failed(IntentError::Cancelled),
        Ok(true) => {
            if state.link == LinkState::Unlinked {
                state.link = LinkState::Linked;
                ctx.update_health(|health| {
                    health.market = BackendHealth::new(
                        HealthState::Idle,
                        "Account linked; orders not fetched yet",
                    );
                });
            }
            Outcome::Done
        }
        Ok(false) => {
            state.clear_account();
            ctx.update_health(|health| {
                health.market = BackendHealth::new(HealthState::Idle, NO_ACCOUNT);
            });
            Outcome::Done
        }
        Err(error) => {
            MarketState::record_failure(error, ctx);
            market_failure(error)
        }
    };
    ctx.complete(intent, outcome);
}

fn on_linked(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    result: Result<super::work::LinkedAccount, Failure>,
    initial_generation: u64,
    attempted_generation: Arc<AtomicU64>,
) {
    let attempted_generation = attempted_generation.load(Ordering::SeqCst);
    let outcome = match result {
        Err(Failure::Superseded) => Outcome::Failed(IntentError::Cancelled),
        Err(Failure::Market(error)) => {
            if attempted_generation != initial_generation {
                if attempted_generation != state.shared.generation() {
                    ctx.complete(intent, Outcome::Failed(IntentError::Cancelled));
                    return;
                }
                state.invalidate_unconfirmed_credential();
                MarketState::record_failure(error, ctx);
            }
            tracing::warn!("market: link failed: {error}");
            market_failure(error)
        }
        Ok((generation, _, _)) if generation != state.shared.generation() => {
            Outcome::Failed(IntentError::Cancelled)
        }
        Ok((generation, identity, fetched)) => {
            tracing::info!("market: sign in ok");
            // A new credential may be another account: nothing the old one held applies,
            // including the presence connection it authenticated.
            state.clearing = None;
            state.signed_out = false;
            state.clear_account();
            state.account_generation = Some(generation);
            state.identity = identity;
            state.identity_recovery_attempted = true;
            state.link = LinkState::Linked;
            state.min_seq = state.next_seq;
            match fetched {
                Ok(account) => state.set_account(account, ctx),
                Err(error) => MarketState::record_failure(error, ctx),
            }
            Outcome::Done
        }
    };
    ctx.complete(intent, outcome);
}

fn on_read(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    ticket: Ticket,
    recover_identity: bool,
    result: Result<Account, MarketError>,
) {
    let mut ticket = ticket;
    let mut observed_loss = false;
    if matches!(result, Ok(Account::Unlinked))
        && let Some(generation) = state.shared.missing_epoch(ticket.generation)
    {
        ticket.generation = generation;
        observed_loss = true;
        state.account_generation = Some(generation);
        state.identity_recovery_attempted = false;
    }
    let outcome = if ticket.generation != state.shared.generation() {
        Outcome::Failed(IntentError::Cancelled)
    } else if ticket.seq < state.min_seq && !observed_loss {
        // Retry identity recovery if its result was superseded before it could be applied.
        if recover_identity && state.identity.is_none() {
            state.identity_recovery_attempted = false;
        }
        Outcome::Done
    } else {
        state.min_seq = state.min_seq.max(ticket.seq);
        match result {
            Ok(account) => {
                state.set_account(account, ctx);
                Outcome::Done
            }
            Err(error) => {
                if recover_identity && state.identity.is_none() {
                    state.identity_recovery_attempted = false;
                }
                tracing::warn!("market: order refresh failed: {error}");
                MarketState::record_failure(error, ctx);
                market_failure(error)
            }
        }
    };
    ctx.complete(intent, outcome);
}

fn on_written(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    generation: u64,
    order: Option<String>,
    result: Result<Result<Account, MarketError>, MarketError>,
) {
    let mutation_result = state.shared.take_write_result(intent);
    let partial_batch = state.shared.take_partial_batch(intent);
    let stale_batch = state.shared.take_stale_batch(intent);
    let sale = state.writing_sales.remove(&intent);
    if sale
        && (result.is_ok()
            || partial_batch
            || mutation_result.as_ref().is_some_and(|r| {
                !matches!(
                    r,
                    Err(MarketError::Forbidden | MarketError::Rejected | MarketError::RateLimited)
                )
            }))
    {
        state.sale_stock_lost = true;
    }
    let preserves_stock = state.writing_stock.remove(&intent).unwrap_or_default();
    let batch_orders = state.writing_batch.remove(&intent).unwrap_or_default();
    let written_order = order.clone();
    state.release_write(order, intent);
    let outcome = if generation != state.shared.generation() {
        mutation_result.map_or(Outcome::Failed(IntentError::Cancelled), mutation_outcome)
    } else {
        // The account changed: a read already in flight describes a list about to be
        // superseded.
        state.min_seq = state.next_seq;
        if stale_batch {
            invalidate_stale_batch(state, ctx);
        }
        let may_have_changed = result.is_ok()
            || partial_batch
            || (mutation_result.is_some()
                && !matches!(
                    result,
                    Err(MarketError::Forbidden | MarketError::Rejected | MarketError::RateLimited)
                ));
        if may_have_changed {
            for order_id in batch_orders {
                state.local_order_updates.remove(&order_id);
            }
        }
        match result {
            Ok(refreshed) => {
                tracing::info!("market: order write ok");
                match refreshed {
                    Ok(account) => {
                        let written_order = match written_order.as_deref() {
                            Some("__create__") => state.created_order(&account),
                            id => id.map(str::to_owned),
                        };
                        if let Some(order_id) = written_order.as_deref() {
                            if preserves_stock {
                                if let Account::Orders { ref orders, .. } = account
                                    && let Some(updated_at) = orders
                                        .iter()
                                        .find(|o| o.id == order_id)
                                        .and_then(|o| o.updated_at)
                                {
                                    state
                                        .local_order_updates
                                        .insert(order_id.to_owned(), updated_at.unix_seconds());
                                }
                            } else {
                                state.local_order_updates.remove(order_id);
                            }
                        }
                        state.set_account(account, ctx);
                    }
                    Err(error) => {
                        state.orders = None;
                        state.fetched_at = None;
                        tracing::warn!("market: order refresh after write failed: {error}");
                        ctx.update_health(|health| {
                            health.market = degraded("Order change succeeded, but orders could not be refreshed. Refresh before making another change.", &health.market);
                        });
                    }
                }
                Outcome::Done
            }
            Err(error) => {
                // An admitted request may have reached the server even when the response was lost.
                // Discard the account view until a successful refresh prevents an accidental replay.
                if mutation_result.is_some()
                    && (partial_batch
                        || !matches!(
                            error,
                            MarketError::Forbidden
                                | MarketError::Rejected
                                | MarketError::RateLimited
                        ))
                {
                    state.orders = None;
                    state.fetched_at = None;
                }
                tracing::warn!("market: order write failed: {error}");
                if error == MarketError::Unauthorized {
                    state.set_account(Account::NeedsRelink, ctx);
                    if partial_batch {
                        ctx.update_health(|health| {
                            health.market = degraded("Some sales succeeded. Relink and refresh orders before trying again.", &health.market);
                        });
                    }
                } else if stale_batch {
                    // The preflight already explains why the account must be refreshed.
                } else if partial_batch {
                    ctx.update_health(|health| {
                        health.market = degraded(
                            "Some sales succeeded. Refresh orders before trying again.",
                            &health.market,
                        );
                    });
                } else if mutation_result.is_some() && error == MarketError::Unreachable {
                    ctx.update_health(|health| {
                        health.market = degraded("Order change may have reached warframe.market. Refresh orders before trying again.", &health.market);
                    });
                } else {
                    MarketState::record_failure(error, ctx);
                }
                market_failure(if partial_batch {
                    MarketError::Unreachable
                } else {
                    error
                })
            }
        }
    };
    ctx.complete(intent, outcome);
}

fn invalidate_stale_batch(state: &mut MarketState, ctx: &mut Ctx<'_>) {
    state.orders = None;
    state.fetched_at = None;
    ctx.update_health(|health| {
        health.market = degraded(
            "Order terms changed. Refresh orders before making changes.",
            &health.market,
        );
    });
}

fn on_signed_out(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    generation: u64,
    result: Result<(), Failure>,
) {
    let current = state.clearing == Some(generation) && state.shared.generation() == generation;
    if current {
        state.clearing = None;
        state.clear_failed = result.is_err();
    }
    let outcome = match result {
        Ok(()) => {
            tracing::info!("market: sign out ok");
            Outcome::Done
        }
        Err(Failure::Superseded) => Outcome::Failed(IntentError::Cancelled),
        Err(Failure::Market(error)) => {
            tracing::warn!("market: sign out failed: {error}");
            if current {
                ctx.update_health(|health| {
                health.market = degraded(
                    "Could not remove the saved account. Unlock the keyring and retry CLEAR ACCOUNT; it may return after restart.",
                    &health.market,
                );
            });
            }
            market_failure(error)
        }
    };
    ctx.complete(intent, outcome);
}

fn on_connected(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    intent: IntentId,
    epoch: u64,
    generation: u64,
    initial: Presence,
    result: Result<PresenceConnect, MarketError>,
) {
    state.connecting.remove(&epoch);
    let result = match result {
        Ok(PresenceConnect::Registered(link)) => Ok(link),
        Ok(PresenceConnect::Stale) => Err(MarketError::Unauthorized),
        Ok(PresenceConnect::CloseFailed(link)) => {
            state.retiring.push(link);
            state.retirement_failed = true;
            state.retirement_revision += 1;
            Err(MarketError::Unauthorized)
        }
        Err(error) => Err(error),
    };
    let outcome = if epoch != state.shared.presence_epoch() {
        // A newer epoch owns any link retained by Shared.
        Outcome::Failed(IntentError::Cancelled)
    } else if generation != state.shared.generation() {
        // Shared retained this completed socket; retire exactly this stale epoch.
        state.release_presence();
        Outcome::Failed(IntentError::Cancelled)
    } else {
        match result {
            Ok(link) => {
                // The game may have changed while the connector was running.
                if let Some(wanted) = state.presence.wanted.filter(|wanted| *wanted != initial) {
                    link.set(wanted);
                }
                state.presence.link_id += 1;
                state.presence.committed = link.committed();
                state.presence.link = Some(link);
                state.watch(ctx);
                Outcome::Done
            }
            Err(error) => {
                state.presence.wanted = None;
                state.presence.auto = false;
                market_failure(error)
            }
        }
    };
    ctx.complete(intent, outcome);
}

fn on_watched(
    state: &mut MarketState,
    ctx: &mut Ctx<'_>,
    epoch: u64,
    link_id: u64,
    committed: Option<Presence>,
) {
    if epoch == state.shared.presence_epoch() && link_id == state.presence.link_id {
        state.presence.committed = committed;
        state.watch(ctx);
    }
}
