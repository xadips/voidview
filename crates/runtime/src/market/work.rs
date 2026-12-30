//! What runs on `Network` workers: reads, sign-in, writes. Nothing here touches runtime state; a
//! worker returns what it found and the core applies it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use warframe_market::{
    MarketError, MarketItems, MarketOrder, MarketRequest, MarketResponse, MarketSet, MarketToken,
    MarketTransport, Method, NewBuyOrder, NewSellOrder, RequestControl, close_order,
    create_buy_order, create_order, delete_order, list_mine, set_order_price, set_order_quantity,
    set_order_visibility, update_order,
};

use super::{MarketBackend, OrderSide, PresenceConnector, PresenceLink};
use crate::intent::{IntentId, Outcome, Secret};
use crate::worker::CancelToken;

use platform::lock;

type WriteResults = HashMap<IntentId, Result<(), MarketError>>;

#[derive(Debug)]
pub(crate) enum PresenceConnect {
    Registered(Arc<dyn PresenceLink>),
    Stale,
    CloseFailed(Arc<dyn PresenceLink>),
}

/// State the core and its workers both need. The core is the only writer of `presence_epoch`; the
/// credential generation moves under `credential`.
///
/// `generation` identifies the credential: forgetting it or replacing it advances it, keeping a
/// renewed token does not. A result stamped with an older generation describes a credential that
/// is gone and is dropped.
#[derive(Default)]
pub(crate) struct Shared {
    generation: AtomicU64,
    credential_present: AtomicBool,
    missing_generation: AtomicU64,
    presence_epoch: AtomicU64,
    presence_link: Mutex<Option<Arc<dyn PresenceLink>>>,
    /// Admitted write results survive shutdown even if their later refresh is cancelled.
    write_results: Mutex<WriteResults>,
    partial_batches: Mutex<HashSet<IntentId>>,
    stale_batches: Mutex<HashSet<IntentId>>,
    /// Held while the keyring is written or cleared, so a sign-out cannot be undone by a worker
    /// that read the token before it.
    credential: Mutex<()>,
    /// warframe.market's item table: 1.6 MB in one request, fetched once per session.
    items: Mutex<Option<Arc<MarketItems>>>,
    fetching: Mutex<()>,
}

impl Shared {
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn missing_epoch(&self, generation: u64) -> Option<u64> {
        let next = generation.wrapping_add(1);
        (self.missing_generation.load(Ordering::SeqCst) == next && self.generation() == next)
            .then_some(next)
    }

    /// Forgets the credential: reads that began before this are superseded.
    pub(crate) fn forget(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn presence_epoch(&self) -> u64 {
        self.presence_epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn next_presence_epoch(&self) -> (u64, Option<Arc<dyn PresenceLink>>) {
        let mut active = lock(&self.presence_link);
        let next = self.presence_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        (next, active.take())
    }

    /// Register a newly created socket only while its epoch remains current. Connecting and
    /// closing may block, so neither operation holds the lock used by the core to retire it.
    pub(crate) fn connect_presence(
        &self,
        epoch: u64,
        connector: &dyn PresenceConnector,
        secret: &Secret,
        initial: warframe_status::Presence,
    ) -> PresenceConnect {
        if self.presence_epoch() != epoch {
            return PresenceConnect::Stale;
        }
        let link = connector.connect(secret, initial);
        let mut active = lock(&self.presence_link);
        if self.presence_epoch() != epoch {
            drop(active);
            return if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| link.close()))
                .is_ok()
            {
                PresenceConnect::Stale
            } else {
                PresenceConnect::CloseFailed(link)
            };
        }
        *active = Some(Arc::clone(&link));
        PresenceConnect::Registered(link)
    }

    pub(crate) fn take_write_result(&self, intent: IntentId) -> Option<Result<(), MarketError>> {
        lock(&self.write_results).remove(&intent)
    }

    pub(crate) fn take_partial_batch(&self, intent: IntentId) -> bool {
        lock(&self.partial_batches).remove(&intent)
    }

    pub(crate) fn take_stale_batch(&self, intent: IntentId) -> bool {
        lock(&self.stale_batches).remove(&intent)
    }

    pub(crate) fn shutdown_write_results(&self) -> Vec<(IntentId, Outcome)> {
        lock(&self.write_results)
            .drain()
            .map(|(id, result)| (id, super::mutation_outcome(result)))
            .collect()
    }

    pub(crate) fn items(&self) -> Option<Arc<MarketItems>> {
        lock(&self.items).clone()
    }
}

/// Why a worker produced nothing to apply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Failure {
    Market(MarketError),
    /// The credential changed under the worker; its work no longer applies.
    Superseded,
}

impl From<MarketError> for Failure {
    fn from(error: MarketError) -> Self {
        Self::Market(error)
    }
}

pub(crate) type LinkedAccount = (u64, Option<Secret>, Result<Account, MarketError>);

/// What the account holds, as a read found it.
#[derive(Debug)]
pub(crate) enum Account {
    Unlinked,
    /// The server refused the credential.
    NeedsRelink,
    Orders {
        orders: Vec<MarketOrder>,
        /// Unix seconds.
        fetched_at: u64,
        /// Whether the renewed token reached the secret store.
        kept: bool,
        identity: Option<Secret>,
        retry_identity: bool,
    },
}

#[derive(Debug)]
pub(crate) enum Write {
    Price {
        order_id: String,
        platinum: u32,
    },
    Visibility {
        order_id: String,
        visible: bool,
    },
    Close {
        order_id: String,
        quantity: u32,
    },
    CloseBatch {
        lots: Vec<super::OrderClose>,
        expected: Vec<MarketOrder>,
    },
    Delete {
        order_id: String,
    },
    Quantity {
        order_id: String,
        quantity: u32,
    },
    Update {
        order_id: String,
        platinum: u32,
        quantity: u32,
    },
    Reduce((String, u32, u32, MarketOrder)),
    CreateSet {
        path: String,
        platinum: u32,
        quantity: u32,
        visible: bool,
        items: Arc<MarketItems>,
    },
    CreateManual {
        side: OrderSide,
        item_id: String,
        rank: Option<u32>,
        subtype: Option<String>,
        per_trade: Option<u32>,
        platinum: u32,
        quantity: u32,
        visible: bool,
    },
    Create {
        row_id: String,
        at_max: bool,
        platinum: u32,
        quantity: u32,
        visible: bool,
        items: Arc<MarketItems>,
    },
}

pub(crate) struct Work {
    pub(crate) backend: Arc<dyn MarketBackend>,
    pub(crate) shared: Arc<Shared>,
    /// The credential generation this work belongs to.
    pub(crate) generation: u64,
    pub(crate) cancel: CancelToken,
    pub(crate) secondary_cancel: Option<CancelToken>,
    /// The generation a panic belongs to, including a credential replacement in progress.
    pub(crate) panic_generation: Arc<AtomicU64>,
    /// Whether this work successfully stored its replacement credential.
    pub(crate) panic_linked: Arc<AtomicBool>,
}

struct Admission<'a> {
    work: &'a Work,
    authenticated: bool,
    admitted: Option<&'a AtomicBool>,
}

impl RequestControl for Admission<'_> {
    fn sleep(&self, duration: Duration) -> bool {
        match &self.work.secondary_cancel {
            Some(other) => CancelToken::sleep_any(&[&self.work.cancel, other], duration),
            None => self.work.cancel.sleep(duration),
        }
    }
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        use std::future::Future;
        let mut primary = Box::pin(self.work.cancel.cancelled());
        let mut secondary = self
            .work
            .secondary_cancel
            .as_ref()
            .map(|token| Box::pin(token.cancelled()));
        Box::pin(std::future::poll_fn(move |cx| {
            if primary.as_mut().poll(cx).is_ready()
                || secondary
                    .as_mut()
                    .is_some_and(|f| f.as_mut().poll(cx).is_ready())
            {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        }))
    }
    fn admit(&self) -> bool {
        if self.work.cancel.is_cancelled()
            || self
                .work
                .secondary_cancel
                .as_ref()
                .is_some_and(CancelToken::is_cancelled)
        {
            return false;
        }
        let admitted = if self.authenticated {
            let _held = lock(&self.work.shared.credential);
            !self.work.cancel.is_cancelled()
                && !self
                    .work
                    .secondary_cancel
                    .as_ref()
                    .is_some_and(CancelToken::is_cancelled)
                && self.work.generation == self.work.shared.generation()
        } else {
            true
        };
        if admitted && let Some(marker) = self.admitted {
            marker.store(true, Ordering::SeqCst);
        }
        admitted
    }
}

struct ControlledTransport<'a> {
    work: &'a Work,
    mutation: bool,
    bind_generation: bool,
    admitted: Option<&'a AtomicBool>,
}

impl MarketTransport for ControlledTransport<'_> {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        let authenticated = self.bind_generation && request.token.is_some();
        let admission = Admission {
            work: self.work,
            authenticated,
            admitted: self.admitted,
        };
        let operation = match (request.method, request.url.as_str()) {
            (Method::Get, url) if url.ends_with("/v2/orders/my") => Some("read_mine"),
            (Method::Post, url) if url.ends_with("/v2/order") => Some("create"),
            (Method::Post, url) if url.contains("/v2/order/") && url.ends_with("/close") => {
                Some("close")
            }
            (Method::Patch, url) if url.contains("/v2/order/") => Some("update"),
            (Method::Delete, url) if url.contains("/v2/order/") => Some("delete"),
            _ => None,
        };
        let response =
            self.work
                .backend
                .transport()
                .send_controlled(request, &admission, self.mutation);
        if let (Some(operation), Ok(response)) = (operation, &response)
            && !(200..300).contains(&response.status)
        {
            tracing::warn!(
                operation,
                status = response.status,
                "market: order request failed"
            );
        }
        response
    }
}

impl Work {
    pub(crate) fn with_cancel(mut self, cancel: &CancelToken) -> Self {
        self.cancel = cancel.clone();
        self
    }

    pub(crate) fn with_secondary_cancel(mut self, cancel: &CancelToken) -> Self {
        self.secondary_cancel = Some(cancel.clone());
        self
    }

    pub(crate) fn transport(&self) -> impl MarketTransport + '_ {
        ControlledTransport {
            work: self,
            mutation: false,
            bind_generation: true,
            admitted: None,
        }
    }

    pub(crate) fn unbound_transport(&self) -> impl MarketTransport + '_ {
        ControlledTransport {
            work: self,
            mutation: false,
            bind_generation: false,
            admitted: None,
        }
    }

    /// Reads a public-only cached response when fresh, revalidating against this bulk table.
    pub(crate) fn public_set(
        &self,
        items: &MarketItems,
        id: &str,
        slug: &str,
    ) -> Result<MarketSet, MarketError> {
        if items.set_slug(id) != Some(slug) {
            return Err(MarketError::Malformed);
        }
        if let Some(body) = self.backend.load_public_set(slug)
            && let Ok(set) = items.parse_set_response(id, slug, &body)
        {
            return Ok(set);
        }
        let (set, body) = items.fetch_set_data(&self.transport(), id, slug)?;
        self.backend.store_public_set(slug, &body);
        Ok(set)
    }
    pub(crate) fn token(&self) -> Result<Option<MarketToken>, MarketError> {
        self.secret()
            .map(|held| held.map(|secret| MarketToken::new(secret.expose().to_owned())))
    }

    pub(crate) fn secret(&self) -> Result<Option<Secret>, MarketError> {
        // Loading and replacement use the same lock: a worker approved for one generation
        // cannot pick up a credential stored under another generation.
        let _held = lock(&self.shared.credential);
        if self.shared.generation() != self.generation {
            return Err(MarketError::CredentialUnavailable);
        }
        let secret = self
            .backend
            .secrets()
            .load()
            .map_err(|_| MarketError::CredentialUnavailable)?;
        if secret.is_some() {
            self.shared.credential_present.store(true, Ordering::SeqCst);
        } else if self.shared.credential_present.swap(false, Ordering::SeqCst) {
            let next = self.generation.wrapping_add(1);
            if self
                .shared
                .generation
                .compare_exchange(self.generation, next, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                self.shared.missing_generation.store(next, Ordering::SeqCst);
            }
        }
        Ok(secret)
    }

    /// Keep a renewal only while its original token is still current. A delayed response must not
    /// replace a newer renewal or bring back a signed-out account.
    fn keep(&self, original: &MarketToken, renewed: &MarketToken) -> Result<(), MarketError> {
        if original.expose() == renewed.expose() {
            return Ok(());
        }
        let _held = lock(&self.shared.credential);
        if self.shared.generation() != self.generation {
            return Ok(());
        }
        let secrets = self.backend.secrets();
        let current = secrets
            .load()
            .map_err(|_| MarketError::CredentialUnavailable)?;
        if current.as_ref().map(Secret::expose) != Some(original.expose()) {
            return Ok(());
        }
        secrets
            .renew(&Secret::new(renewed.expose()))
            .map_err(|_| MarketError::CredentialUnavailable)
    }

    /// Stores a new credential and advances the generation, unless one was forgotten since this
    /// work began. Returns the work now belonging to the new generation.
    fn replace(self, token: &MarketToken) -> Result<Self, Failure> {
        let shared = Arc::clone(&self.shared);
        let _held = lock(&shared.credential);
        let advanced = self.generation + 1;
        shared
            .generation
            .compare_exchange(
                self.generation,
                advanced,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .map_err(|_| Failure::Superseded)?;
        self.panic_generation.store(advanced, Ordering::SeqCst);
        self.backend
            .secrets()
            .store(&Secret::new(token.expose()))
            .map_err(|_| MarketError::CredentialUnavailable)?;
        self.shared.credential_present.store(true, Ordering::SeqCst);
        self.panic_linked.store(true, Ordering::SeqCst);
        Ok(Self {
            generation: advanced,
            ..self
        })
    }

    /// Removes the stored token unless a newer credential has replaced `forgotten`.
    pub(crate) fn clear(&self, forgotten: u64) -> Result<(), Failure> {
        let _held = lock(&self.shared.credential);
        if self.shared.generation() != forgotten {
            return Err(Failure::Superseded);
        }
        self.backend
            .secrets()
            .clear()
            .map_err(|_| Failure::Market(MarketError::CredentialUnavailable))?;
        self.shared
            .credential_present
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    /// The item table, fetched on first use. Concurrent first uses wait for one fetch.
    pub(crate) fn items(&self) -> Result<Arc<MarketItems>, MarketError> {
        if let Some(items) = self.shared.items() {
            return Ok(items);
        }
        let _fetching = lock(&self.shared.fetching);
        if let Some(items) = self.shared.items() {
            return Ok(items);
        }
        self.fetch_items()
    }

    /// Fetches the item table and keeps it. The caller holds the `fetching` lock.
    fn fetch_items(&self) -> Result<Arc<MarketItems>, MarketError> {
        let items = Arc::new(MarketItems::fetch(&self.transport())?);
        *lock(&self.shared.items) = Some(Arc::clone(&items));
        Ok(items)
    }

    pub(crate) fn refresh_items(&self) -> Result<Arc<MarketItems>, MarketError> {
        let before = self.shared.items();
        let _fetching = lock(&self.shared.fetching);
        let after = self.shared.items();
        let changed = match (&before, &after) {
            (Some(before), Some(after)) => !Arc::ptr_eq(before, after),
            (None, Some(_)) => true,
            _ => false,
        };
        if changed {
            return Ok(after.expect("changed implies a table"));
        }
        self.fetch_items()
    }

    /// The account as `token` sees it. A refused credential is the account's own state, not a
    /// failed request.
    fn account(&self, token: &MarketToken, kept: bool) -> Result<Account, MarketError> {
        self.items()?;
        match list_mine(&self.transport(), token) {
            Ok((orders, renewed)) => {
                let kept = self.keep(token, &renewed).is_ok() && kept;
                Ok(Account::Orders {
                    orders,
                    fetched_at: platform::unix_now().unwrap_or(0),
                    kept,
                    identity: token.account_identity().map(Secret::new),
                    retry_identity: false,
                })
            }
            Err(MarketError::Unauthorized) => Ok(Account::NeedsRelink),
            Err(error) => Err(error),
        }
    }

    /// An unlinked session asks for nothing: a request for an account with no token spends a slot
    /// to be told 401.
    pub(crate) fn read(&self, recover_identity: bool) -> Result<Account, MarketError> {
        match self.token()? {
            None => Ok(Account::Unlinked),
            Some(token) => {
                let mut kept = true;
                let mut retry_identity = false;
                let token = if recover_identity {
                    match warframe_market::verify_token(&self.transport(), &token) {
                        Ok(verified) => {
                            if verified.expose() != token.expose() {
                                kept = self.keep(&token, &verified).is_ok();
                            }
                            verified
                        }
                        Err(MarketError::Unauthorized) => token,
                        Err(_) => {
                            retry_identity = true;
                            token
                        }
                    }
                } else {
                    token
                };
                let mut account = self.account(&token, kept)?;
                if let Account::Orders {
                    retry_identity: retry,
                    ..
                } = &mut account
                {
                    *retry = retry_identity;
                }
                Ok(account)
            }
        }
    }

    /// Keeps `token` as the credential, then reads the account with it. The outer error is a
    /// failure to link; the inner one a failure to read afterwards, which leaves the account
    /// linked.
    pub(crate) fn link(self, token: &MarketToken) -> Result<LinkedAccount, Failure> {
        let work = self.replace(token)?;
        Ok((
            work.generation,
            token.account_identity().map(Secret::new),
            work.account(token, true),
        ))
    }

    /// Performs one write, then reads the account again so the list reflects it. The outer error
    /// means the write did not happen; the inner one that the list could not be refreshed.
    pub(crate) fn write(
        &self,
        intent: IntentId,
        write: Write,
    ) -> Result<Result<Account, MarketError>, MarketError> {
        let token = self.token()?.ok_or(MarketError::Unauthorized)?;
        let admitted = AtomicBool::new(false);
        let transport = ControlledTransport {
            work: self,
            mutation: true,
            bind_generation: true,
            admitted: Some(&admitted),
        };
        let transport = &transport as &dyn MarketTransport;
        let renewed = match write {
            Write::Price { order_id, platinum } => {
                set_order_price(transport, &token, &order_id, platinum)
            }
            Write::Visibility { order_id, visible } => {
                set_order_visibility(transport, &token, &order_id, visible)
            }
            Write::Close { order_id, quantity } => {
                close_order(transport, &token, &order_id, quantity)
            }
            Write::CloseBatch { lots, expected } => {
                return self.close_batch(intent, lots, expected, token, transport, &admitted);
            }
            Write::Reduce(reduction) => {
                return self.reduce_order(intent, reduction, token, transport, &admitted);
            }
            Write::Delete { order_id } => delete_order(transport, &token, &order_id),
            Write::Quantity { order_id, quantity } => {
                set_order_quantity(transport, &token, &order_id, quantity)
            }
            Write::Update {
                order_id,
                platinum,
                quantity,
            } => update_order(transport, &token, &order_id, platinum, quantity),
            Write::CreateSet {
                path,
                platinum,
                quantity,
                visible,
                items,
            } => {
                let listing = items.set_listing(&path).ok_or(MarketError::Rejected)?;
                create_order(
                    transport,
                    &token,
                    NewSellOrder::from_listing(listing, platinum, quantity, visible),
                )
            }
            Write::CreateManual {
                side,
                item_id,
                rank,
                subtype,
                per_trade,
                platinum,
                quantity,
                visible,
            } => match side {
                OrderSide::Buy => create_buy_order(
                    transport,
                    &token,
                    NewBuyOrder {
                        item_id: &item_id,
                        platinum,
                        quantity,
                        visible,
                        rank,
                        subtype: subtype.as_deref(),
                        per_trade,
                    },
                ),
                OrderSide::Sell => create_order(
                    transport,
                    &token,
                    NewSellOrder {
                        item_id: &item_id,
                        platinum,
                        quantity,
                        visible,
                        rank,
                        subtype: subtype.as_deref(),
                        per_trade,
                    },
                ),
            },
            Write::Create {
                row_id,
                at_max,
                platinum,
                quantity,
                visible,
                items,
            } => {
                let listing = items
                    .listing_for(&row_id, at_max)
                    .ok_or(MarketError::Rejected)?;
                create_order(
                    transport,
                    &token,
                    NewSellOrder::from_listing(listing, platinum, quantity, visible),
                )
            }
        };
        if admitted.load(Ordering::SeqCst) {
            lock(&self.shared.write_results)
                .insert(intent, renewed.as_ref().map(|_| ()).map_err(|error| *error));
        }
        let renewed = renewed?;
        let kept = self.keep(&token, &renewed).is_ok();
        Ok(self.account(&renewed, kept))
    }
    fn reduce_order(
        &self,
        intent: IntentId,
        (order_id, platinum, quantity, expected): (String, u32, u32, MarketOrder),
        token: MarketToken,
        transport: &dyn MarketTransport,
        admitted: &AtomicBool,
    ) -> Result<Result<Account, MarketError>, MarketError> {
        let (actual, current) = list_mine(&self.transport(), &token)?;
        let mut kept = self.keep(&token, &current).is_ok();
        if !actual
            .iter()
            .any(|order| same_order_terms(&expected, order))
        {
            lock(&self.shared.stale_batches).insert(intent);
            return Err(MarketError::Rejected);
        }
        let result = update_order(transport, &current, &order_id, platinum, quantity);
        if admitted.load(Ordering::SeqCst) {
            lock(&self.shared.write_results)
                .insert(intent, result.as_ref().map(|_| ()).map_err(|error| *error));
        }
        let renewed = result?;
        kept = self.keep(&current, &renewed).is_ok() && kept;
        Ok(self.account(&renewed, kept))
    }

    fn close_batch(
        &self,
        intent: IntentId,
        lots: Vec<super::OrderClose>,
        expected: Vec<MarketOrder>,
        token: MarketToken,
        transport: &dyn MarketTransport,
        admitted: &AtomicBool,
    ) -> Result<Result<Account, MarketError>, MarketError> {
        let (actual, mut current) = list_mine(&self.transport(), &token)?;
        let mut kept = self.keep(&token, &current).is_ok();
        let unchanged = expected
            .iter()
            .all(|before| actual.iter().any(|after| same_order_terms(before, after)));
        if !unchanged {
            lock(&self.shared.stale_batches).insert(intent);
            return Err(MarketError::Rejected);
        }
        let mut completed = false;
        let count = lots.len();
        for (index, lot) in lots.into_iter().enumerate() {
            let result = close_order(transport, &current, &lot.order_id, lot.quantity);
            if admitted.load(Ordering::SeqCst) {
                let recorded = match &result {
                    Ok(_) if index + 1 < count => Err(MarketError::Unreachable),
                    Ok(_) => Ok(()),
                    Err(_) if completed => Err(MarketError::Unreachable),
                    Err(error) => Err(*error),
                };
                lock(&self.shared.write_results).insert(intent, recorded);
            }
            let renewed = match result {
                Ok(token) => token,
                Err(error) => {
                    if completed {
                        lock(&self.shared.partial_batches).insert(intent);
                    }
                    return Err(error);
                }
            };
            completed = true;
            kept = self.keep(&current, &renewed).is_ok() && kept;
            current = renewed;
        }
        Ok(self.account(&current, kept))
    }
}

fn same_order_terms(before: &MarketOrder, after: &MarketOrder) -> bool {
    before.id == after.id
        && before.item_id == after.item_id
        && before.kind == after.kind
        && before.platinum == after.platinum
        && before.quantity == after.quantity
        && before.per_trade == after.per_trade
        && before.rank == after.rank
        && before.subtype == after.subtype
        && before.visible == after.visible
        && before.charges == after.charges
        && before.amber_stars == after.amber_stars
        && before.cyan_stars == after.cyan_stars
        && before.comparison_supported == after.comparison_supported
        && before.updated_at == after.updated_at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeBackend;
    use crate::secrets::{SecretBacking, SecretError, SecretStore};

    struct Store(Mutex<Option<Secret>>);

    impl SecretStore for Store {
        fn load(&self) -> Result<Option<Secret>, SecretError> {
            Ok(lock(&self.0).clone())
        }

        fn store(&self, secret: &Secret) -> Result<(), SecretError> {
            *lock(&self.0) = Some(secret.clone());
            Ok(())
        }

        fn clear(&self) -> Result<(), SecretError> {
            lock(&self.0).take();
            Ok(())
        }

        fn backing(&self) -> SecretBacking {
            SecretBacking::Keyring
        }
    }

    #[test]
    fn secondary_cancel_stops_admission_pacing_and_async_wait() {
        use std::task::{Context, Poll, Waker};
        let primary = CancelToken::new();
        let secondary = CancelToken::new();
        let work = Work {
            backend: Arc::new(FakeBackend::new()),
            shared: Arc::new(Shared::default()),
            generation: 0,
            cancel: primary,
            secondary_cancel: Some(secondary.clone()),
            panic_generation: Arc::new(AtomicU64::new(0)),
            panic_linked: Arc::new(AtomicBool::new(false)),
        };
        let control = Admission {
            work: &work,
            authenticated: false,
            admitted: None,
        };
        let mut cancelled = control.cancelled();
        let mut context = Context::from_waker(Waker::noop());
        assert_eq!(cancelled.as_mut().poll(&mut context), Poll::Pending);
        assert!(control.admit());
        secondary.cancel();
        assert_eq!(cancelled.as_mut().poll(&mut context), Poll::Ready(()));
        assert!(!control.admit());
        assert!(!control.sleep(Duration::from_secs(1)));
    }

    #[test]
    fn profile_retirement_rejects_a_held_write_before_admission() {
        use std::sync::atomic::AtomicUsize;
        let mut state = super::super::MarketState::default();
        let backend: Arc<dyn MarketBackend> = Arc::new(FakeBackend::new());
        let work = state
            .work(&backend)
            .with_secondary_cancel(&state.profile_writes);
        let mutations = Arc::new(AtomicUsize::new(0));
        let count = mutations.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            let control = Admission {
                work: &work,
                authenticated: true,
                admitted: None,
            };
            if control.admit() {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        ready_rx.recv().unwrap();
        state.retire_profile_writes();
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(mutations.load(Ordering::SeqCst), 0);
        let next = state
            .work(&backend)
            .with_secondary_cancel(&state.profile_writes);
        assert!(
            Admission {
                work: &next,
                authenticated: true,
                admitted: None
            }
            .admit()
        );
        let independent = state.work(&backend);
        state.retire_profile_writes();
        assert!(
            Admission {
                work: &independent,
                authenticated: true,
                admitted: None
            }
            .admit()
        );
    }

    #[test]
    fn stale_clear_does_not_wipe_a_newer_credential() {
        let backend: Arc<dyn MarketBackend> = Arc::new(
            FakeBackend::new().with_keyring(Box::new(Store(Mutex::new(Some(Secret::new("old")))))),
        );
        let shared = Arc::new(Shared::default());
        let forgotten = shared.forget();
        let sign_out_work = Work {
            backend: Arc::clone(&backend),
            shared: Arc::clone(&shared),
            generation: forgotten,
            cancel: CancelToken::new(),
            secondary_cancel: None,
            panic_generation: Arc::new(AtomicU64::new(forgotten)),
            panic_linked: Arc::new(AtomicBool::new(false)),
        };
        let sign_in_work = Work {
            backend: Arc::clone(&backend),
            shared: Arc::clone(&shared),
            generation: forgotten,
            cancel: CancelToken::new(),
            secondary_cancel: None,
            panic_generation: Arc::new(AtomicU64::new(forgotten)),
            panic_linked: Arc::new(AtomicBool::new(false)),
        };

        sign_in_work
            .replace(&MarketToken::new("new".into()))
            .expect("replace succeeds");
        assert_eq!(sign_out_work.clear(forgotten), Err(Failure::Superseded));

        let stored = backend
            .secrets()
            .load()
            .unwrap()
            .map(|s| s.expose().to_owned());
        assert_eq!(stored.as_deref(), Some("new"));
    }
}
