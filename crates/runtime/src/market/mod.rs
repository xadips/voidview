//! Market account state and network work.
//!
//! Network work runs on capability-tagged workers. Credential generations fence stale results and
//! keyring writes; reads use sequence numbers. Reconciliation runs when inputs change, writes
//! require authorization, and presence retains one socket per held status.
mod authorize;
mod events;
mod intents;
mod presence;
mod reconcile;
mod state;
pub(crate) mod trade_sales;
pub use trade_sales::{
    TradeSale, TradeSales, likely_trade_gift, marked_trade_rank, match_sale, sale_includes_order,
    sized_fish,
};
mod work;

pub use warframe_market::{LiveQuote, MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY, MarketError};

/// The time allowed to confirm a selected order's removal.
pub const REMOVE_CONFIRMATION_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);

/// A confirmation is valid only for the same order and before its deadline.
#[derive(Debug, Default)]
pub struct RemoveConfirmation(Option<(String, std::time::Instant)>);

impl RemoveConfirmation {
    pub fn begin(&mut self, order: String, now: std::time::Instant) {
        self.0 = Some((order, now));
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn valid(&self, order: &str, now: std::time::Instant) -> bool {
        self.0.as_ref().is_some_and(|(selected, started)| {
            selected == order
                && now
                    .checked_duration_since(*started)
                    .is_some_and(|elapsed| elapsed < REMOVE_CONFIRMATION_WINDOW)
        })
    }
}

#[cfg(test)]
mod confirmation_tests {
    use super::{REMOVE_CONFIRMATION_WINDOW, RemoveConfirmation};
    use std::time::{Duration, Instant};

    #[test]
    fn confirmation_is_scoped_to_an_order_and_expires_at_the_deadline() {
        let now = Instant::now();
        let mut confirmation = RemoveConfirmation::default();
        confirmation.begin("first".into(), now);
        assert!(confirmation.valid(
            "first",
            now + REMOVE_CONFIRMATION_WINDOW - Duration::from_nanos(1)
        ));
        assert!(!confirmation.valid("first", now + REMOVE_CONFIRMATION_WINDOW));
        assert!(!confirmation.valid("other", now));
        assert!(!confirmation.valid("first", now - Duration::from_nanos(1)));
        confirmation.clear();
        assert!(!confirmation.valid("first", now));
    }
}

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use local_store::SnapshotInstant;
use warframe_market::{
    MarketItems, MarketOrder, MarketToken, MarketTransport, OrderKind, sign_in, verify_token,
};
use warframe_status::Presence;

pub use authorize::{
    BAD_ITEM, BAD_RANK, BAD_SUBTYPE, BAD_TRADE_SIZE, INVENTORY_OUTDATED, ITEM_NOT_LISTABLE,
    ITEM_NOT_ORDERABLE, ITEM_NOT_OWNED, ITEMS_NOT_LOADED, NEEDS_FULL_ACCESS, NOT_LINKED,
    ORDER_BUSY, ORDER_EXCEEDS_HOLDING, ORDER_NOT_A_SELL, ORDER_NOT_HELD, ORDER_NOT_ON_A_ROW,
    ORDER_NOT_OVERSHOOT, OUT_OF_BOUNDS,
};
pub use presence::{PresenceConnector, PresenceLink};

pub const NEEDS_VERIFIED_INVENTORY: &str =
    "refresh inventory successfully before using owned items";

use self::reconcile::{ReconciledOrder, listable_rows, reconcile_orders};
use self::work::{Account, Failure, PresenceConnect, Shared, Work, Write};
use crate::access::AccessPolicy;
use crate::collection::{CollectionRow, Holdings};
use crate::core::{self, Ctx};
use crate::hub::SliceUpdate;
use crate::intent::{IntentError, IntentId, Outcome, Secret};
use crate::model::{BackendError, BackendHealth, HealthState};
use crate::secrets::{SecretBacking, SecretStore};
use crate::worker::{CancelToken, Capability};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LinkState {
    #[default]
    Unlinked,
    Linked,
    /// The server refused the stored credential: a repair, not an invitation.
    NeedsRelink,
}

/// The presence switch: what the server committed and what was last asked for. They differ for
/// the second or two a fresh connection takes to be answered, which is when the screen should say
/// "not yet confirmed" rather than ignore the press.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PresenceView {
    /// What the server last said it committed; `None` is offline.
    pub status: Option<Presence>,
    pub wanted: Option<Presence>,
    /// Whether the status follows the game rather than a choice the player made.
    pub auto: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OrderSide {
    #[default]
    Sell,
    Buy,
}

/// What the collection says about one order. Four states because "we disagree" and "we cannot
/// say" are different claims with different consequences.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OrderStatus {
    /// The comparison cannot be made, so no claim is offered and no fix is put on the row.
    #[default]
    Unverifiable,
    Ok,
    /// The collection holds none of this: the order outlived its item.
    Missing,
    /// The order lists more than the collection holds.
    Overshoot {
        owned: u32,
    },
}

/// An explicit order for any named item. `rank` is present exactly for ranked items, `subtype` exactly
/// for items with subtypes (one of theirs), `per_trade` exactly for bulk-tradable ones.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManualOrderRequest {
    pub item_id: String,
    pub rank: Option<u32>,
    pub subtype: Option<String>,
    pub per_trade: Option<u32>,
    pub platinum: u32,
    pub quantity: u32,
    pub visible: bool,
}

/// Backwards-compatible name for an explicit buy request.
pub type BuyOrderRequest = ManualOrderRequest;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrderRow {
    pub order_id: String,
    pub item_id: String,
    pub listing_slug: Option<String>,
    pub listing_per_trade: Option<u32>,
    /// warframe.market's English name for the item.
    pub name: Option<String>,
    pub side: OrderSide,
    pub platinum: u32,
    pub quantity: u32,
    /// Units one trade moves: `platinum` prices a trade, not a unit.
    pub per_trade: u32,
    pub rank: Option<u32>,
    pub subtype: Option<String>,
    pub visible: bool,
    pub comparison_supported: bool,
    pub charges: Option<u32>,
    pub amber_stars: Option<u32>,
    pub cyan_stars: Option<u32>,
    /// Exact owned copies when verified by a current inventory snapshot.
    pub owned: Option<u32>,
    /// Exact owned copies in the most recent available inventory snapshot, for display.
    pub display_owned: Option<u32>,
    /// The displayed count comes from saved inventory rather than a verified live read.
    pub owned_saved: bool,
    pub can_add_lot: bool,
    pub category: Option<warframe_domain::Category>,
    pub image_name: Option<String>,
    /// The collection row this order belongs to (rank suffix or relic tier included), `None` when
    /// it names no one row: a set, a sculpture, a retired item, a part-ranked copy.
    pub row_id: Option<String>,
    pub status: OrderStatus,
    /// Unix seconds of the order's last change on warframe.market.
    pub updated_at: Option<i64>,
}

/// The listing terms the player saw when queuing a sale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrderSaleTerms {
    pub item_id: String,
    pub side: OrderSide,
    pub platinum: u32,
    pub quantity: u32,
    pub per_trade: u32,
    pub listing_per_trade: Option<u32>,
    pub visible: bool,
    pub rank: Option<u32>,
    pub subtype: Option<String>,
    pub updated_at: Option<i64>,
    pub charges: Option<u32>,
    pub amber_stars: Option<u32>,
    pub cyan_stars: Option<u32>,
    pub comparison_supported: bool,
}

impl OrderRow {
    /// Capture the exact terms that must still hold when this queued sale is sent.
    pub fn sale_terms(&self) -> OrderSaleTerms {
        OrderSaleTerms {
            item_id: self.item_id.clone(),
            side: self.side,
            platinum: self.platinum,
            quantity: self.quantity,
            per_trade: self.per_trade,
            listing_per_trade: self.listing_per_trade,
            visible: self.visible,
            rank: self.rank,
            subtype: self.subtype.clone(),
            updated_at: self.updated_at,
            charges: self.charges,
            amber_stars: self.amber_stars,
            cyan_stars: self.cyan_stars,
            comparison_supported: self.comparison_supported,
        }
    }

    pub fn book_key(&self) -> crate::mastery_prices::BookKey {
        crate::mastery_prices::BookKey {
            item_id: self.item_id.clone(),
            rank: self.rank,
            subtype: self.subtype.clone(),
            per_trade: self.listing_per_trade,
        }
    }
}

/// A matching order already exists at the requested price.
pub const DUPLICATE_ORDER: &str =
    "You already have an order at this price. Edit it or choose another price.";
/// Three orders already exist for this item.
pub const ORDER_LIMIT: &str =
    "You already have 3 orders for this item. Edit or remove an order first.";

/// Check exact supported listing dimensions; visibility and quantity do not change identity.
pub fn new_order_conflict(
    orders: &[OrderRow],
    key: &crate::mastery_prices::BookKey,
    side: OrderSide,
    platinum: u32,
) -> Option<&'static str> {
    let matches = |row: &&OrderRow| {
        row.side == side
            && row.comparison_supported
            && row.charges.is_none()
            && row.amber_stars.is_none()
            && row.cyan_stars.is_none()
            && row.item_id == key.item_id
            && row.rank == key.rank
            && row.subtype == key.subtype
            && row.listing_per_trade.map(|_| row.per_trade) == key.per_trade
    };
    if orders
        .iter()
        .filter(|row| row.item_id == key.item_id)
        .count()
        >= 3
    {
        Some(ORDER_LIMIT)
    } else if orders
        .iter()
        .filter(matches)
        .any(|row| row.platinum == platinum)
    {
        Some(DUPLICATE_ORDER)
    } else {
        None
    }
}

/// Display information for an authorized listing identity. The id remains the authority for
/// `CreateOrder`; names and quantities are only descriptive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListableRow {
    pub row_id: String,
    pub name: String,
    pub rank: Option<u32>,
    pub quantity: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListableSet {
    pub row_id: String,
    pub quantity: u32,
    /// Exact collection row and units per set.
    pub components: Vec<(String, u32, u32)>,
}

/// One item the order composer can name: a compact projection of the item table, built once per
/// table load.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketItemOption {
    pub item_id: String,
    pub name: String,
    /// A vetted public slug for the item's warframe.market page.
    pub slug: Option<String>,
    /// `Some` for ranked items: the highest rank an order may name.
    pub max_rank: Option<u32>,
    /// Rank selected when no explicit variant is supplied.
    pub default_rank: u32,
    /// The subtypes an order must pick one of; empty when the item has none.
    pub subtypes: Arc<[String]>,
    /// `Some(1)` for bulk-tradable items, whose orders declare a per-trade size.
    pub per_trade: Option<u32>,
    pub is_set: bool,
}

impl MarketItemOption {
    /// Requiem and Antivirus ranks represent remaining charges.
    fn default_rank(max_rank: Option<u32>, path: Option<&str>) -> u32 {
        if max_rank == Some(3)
            && path.is_some_and(|path| {
                path.starts_with("/Lotus/Upgrades/Mods/Immortal/")
                    || path.starts_with("/Lotus/Upgrades/Mods/DataSpike/Potency/")
            })
        {
            3
        } else {
            0
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarketSlice {
    /// Non-identifying credential generation for scoping displayed actions.
    pub account_generation: u64,
    pub link: LinkState,
    /// A previous account-clear attempt could not remove the persistent credential.
    pub clear_failed: bool,
    pub backing: Option<SecretBacking>,
    /// Shown next to sign-in when the token cannot outlive the session.
    pub backing_note: Option<String>,
    pub orders: Arc<[OrderRow]>,
    /// Unix seconds of the read the orders come from.
    pub fetched_at: Option<u64>,
    /// What the visible sell orders are asking in total. A bulk listing is priced per trade: 300
    /// relics at 18p per six is 900p.
    pub listed_platinum: u32,
    /// Orders carrying a claim (missing or overshooting); unverifiable ones are not problems.
    pub flagged: usize,
    /// The collection rows a listing can be published for, in the collection's order. Empty
    /// without Full access, which provides the evidence.
    pub listable: Arc<[String]>,
    pub listable_details: Arc<[ListableRow]>,
    pub listable_sets: Arc<[ListableSet]>,
    /// Per collection row: units committed by set orders, or unknown.
    pub set_commitments: Arc<[(String, Option<u64>)]>,
    /// Every item an order can be composed for, sorted by name; empty until the item table loads.
    pub item_options: Arc<[MarketItemOption]>,
    /// Items that can be browsed but have unsupported order dimensions.
    pub browse_only: Arc<[MarketItemOption]>,
    pub presence: PresenceView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderClose {
    pub order_id: String,
    pub old_quantity: u32,
    pub per_trade: u32,
    pub quantity: u32,
    pub confirm_last: bool,
    pub terms: OrderSaleTerms,
}

#[derive(Debug)]
pub enum MarketIntent {
    /// Reads whether a token is held; asks the network for nothing.
    RefreshStatus,
    SignIn {
        email: Secret,
        password: Secret,
    },
    /// Verifies a pasted token, then keeps it.
    LinkToken {
        token: Secret,
    },
    SignOut,
    RefreshOrders,
    SetPresence {
        status: Option<Presence>,
        /// Follow the game (in game: `Ingame`, otherwise `Online`) instead of `status`.
        auto: bool,
    },
    MatchOrderPrice {
        order_id: String,
        old_platinum: u32,
        old_quantity: u32,
        old_visible: bool,
        side: OrderSide,
        per_trade: u32,
        target_platinum: u32,
        benchmark_id: String,
        book_key: crate::mastery_prices::BookKey,
    },
    /// Changes only the price of an existing account order.
    SetOrderPrice {
        order_id: String,
        old_platinum: u32,
        platinum: u32,
    },
    SetOrderVisibility {
        order_id: String,
        old_visible: bool,
    },
    AddOrderLot {
        order_id: String,
        old_quantity: u32,
        per_trade: u32,
    },
    CloseOrderLot {
        order_id: String,
        old_quantity: u32,
        per_trade: u32,
        confirm_last: bool,
    },
    CloseOrderLots {
        lots: Vec<OrderClose>,
    },
    RemoveOrder {
        order_id: String,
    },
    CreateSetOrder {
        row_id: String,
        platinum: u32,
        quantity: u32,
        visible: bool,
    },
    CreateOrder {
        row_id: String,
        platinum: u32,
        quantity: u32,
        visible: bool,
    },
    /// Posts a buy order for any named item. Needs a linked account only: nothing about a buy
    /// depends on what is owned. `rank` is present exactly for ranked items, `subtype` exactly
    /// for items with subtypes (one of theirs), `per_trade` exactly for bulk-tradable ones.
    CreateBuyOrder(BuyOrderRequest),
    /// Posts a sell order without requiring inventory ownership.
    CreateManualSellOrder(ManualOrderRequest),
    /// Lowers a listing to the held count.
    SetOrderQuantity {
        order_id: String,
    },
    UpdateOrder {
        order_id: String,
        platinum: u32,
        quantity: u32,
    },
}

impl MarketIntent {
    /// Bind account mutations to the profile and credential displayed to the user.
    pub fn for_displayed_account(self, slices: &crate::Slices) -> crate::Intent {
        if matches!(
            self,
            Self::RefreshStatus
                | Self::SignIn { .. }
                | Self::LinkToken { .. }
                | Self::SignOut
                | Self::RefreshOrders
        ) {
            crate::Intent::Market(self)
        } else {
            crate::Intent::ScopedMarket {
                profile_generation: slices.data.profile.generation,
                account_generation: slices.market.account_generation,
                action: self,
            }
        }
    }
}

/// A worker's result for the core to apply. Opaque: only this module reads it.
#[derive(Debug)]
pub struct Event(Finished);

#[derive(Clone, Copy, Debug)]
struct Ticket {
    generation: u64,
    seq: u64,
}

#[derive(Default)]
struct PanicDetails {
    order: Option<String>,
    read_seq: Option<u64>,
    generation: Option<u64>,
}

#[derive(Debug)]
enum Finished {
    PresenceRetired {
        failed: Vec<Arc<dyn PresenceLink>>,
    },
    Panicked {
        intent: Option<IntentId>,
        name: &'static str,
        scope: PanicScope,
        initial_generation: u64,
        linked: Arc<AtomicBool>,
        order: Option<String>,
        read_seq: Option<u64>,
    },
    Status {
        intent: IntentId,
        generation: u64,
        result: Result<bool, MarketError>,
    },
    /// Sign-in or token link. Success carries the generation of the new credential and what the
    /// first read of the account found.
    Linked {
        intent: IntentId,
        result: Result<work::LinkedAccount, Failure>,
        initial_generation: u64,
        attempted_generation: Arc<AtomicU64>,
    },
    Read {
        intent: IntentId,
        ticket: Ticket,
        recover_identity: bool,
        result: Result<Account, MarketError>,
    },
    /// The outer error means the write did not happen; the inner one that the list could not be
    /// refreshed afterwards.
    Written {
        intent: IntentId,
        generation: u64,
        order: Option<String>,
        result: Result<Result<Account, MarketError>, MarketError>,
    },
    SignedOut {
        intent: IntentId,
        generation: u64,
        result: Result<(), Failure>,
    },
    Connected {
        intent: IntentId,
        epoch: u64,
        generation: u64,
        initial: Presence,
        result: Result<PresenceConnect, MarketError>,
    },
    Watched {
        epoch: u64,
        link_id: u64,
        committed: Option<Presence>,
    },
}

#[derive(Debug)]
enum PanicScope {
    Credential(Arc<AtomicU64>),
    Presence {
        epoch: u64,
        link_id: Option<u64>,
        generation: Option<u64>,
    },
}

pub trait MarketBackend: Send + Sync {
    /// Whether a restored credential should recover its account identity once.
    fn recover_account_identity(&self) -> bool {
        false
    }
    fn secrets(&self) -> &dyn SecretStore;
    /// Why the token falls back to the session, when it does.
    fn secrets_note(&self) -> Option<String>;
    /// Sends one request. Used on workers only; may block.
    fn transport(&self) -> &dyn MarketTransport;
    /// Optional cache for public set-detail responses, independent of credentials and inventory.
    fn load_public_set(&self, _slug: &str) -> Option<Vec<u8>> {
        None
    }
    fn store_public_set(&self, _slug: &str, _body: &[u8]) {}
    fn presence(&self) -> &dyn PresenceConnector;
}

use presence::set_presence;
pub(crate) use presence::{
    event_is_write, event_waits_for_retirement, hold_outcomes, prepare_shutdown, retire_presence,
    retry_retirement,
};
use state::{ConnectGate, NO_ACCOUNT};
pub use state::{MarketState, failure_message};

fn market_failure(error: MarketError) -> Outcome {
    Outcome::Failed(IntentError::Backend(BackendError::Market(error)))
}

fn mutation_outcome(result: Result<(), MarketError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(error) => market_failure(error),
    }
}

fn refused(reason: &'static str) -> Outcome {
    Outcome::Failed(IntentError::Backend(BackendError::Refused(reason)))
}

fn degraded(message: &str, previous: &BackendHealth) -> BackendHealth {
    BackendHealth::new(HealthState::Degraded, message).with_last_success(previous.last_success)
}

fn order_row(entry: &ReconciledOrder, items: &warframe_market::MarketItems) -> OrderRow {
    let order = &entry.order;
    OrderRow {
        order_id: order.id.clone(),
        item_id: order.item_id.clone(),
        listing_slug: items.public_slug(&order.item_id).map(str::to_owned),
        listing_per_trade: items.public_lot_size(&order.item_id),
        name: entry.name.clone(),
        side: match order.kind {
            OrderKind::Sell => OrderSide::Sell,
            OrderKind::Buy => OrderSide::Buy,
        },
        platinum: order.platinum,
        quantity: order.quantity,
        per_trade: order.per_trade,
        rank: order.rank,
        subtype: order.subtype.clone(),
        visible: order.visible,
        comparison_supported: order.comparison_supported,
        charges: order.charges,
        amber_stars: order.amber_stars,
        cyan_stars: order.cyan_stars,
        owned: None,
        display_owned: None,
        owned_saved: false,
        can_add_lot: false,
        category: None,
        image_name: None,
        row_id: entry.row_id.clone(),
        status: entry.status,
        updated_at: order.updated_at.map(SnapshotInstant::unix_seconds),
    }
}

/// The derived step: re-judges the orders against the collection when an input moved, lets a
/// presence that follows the game follow it, and queues the slice if it differs from the last one
/// published. Runs after every command, before the batch publishes and outcomes record.
pub(crate) fn on_derived(
    state: &mut MarketState,
    backend: &dyn MarketBackend,
    holdings: Holdings<'_>,
    policy: AccessPolicy,
    sets: &Arc<crate::selling::SetDetails>,
    game_running: bool,
    pending: &mut Vec<SliceUpdate>,
) {
    state.game_running = game_running;
    state.follow_game();
    state.reconcile(
        holdings,
        policy.acquire_inventory,
        policy.acquire_inventory && holdings.verified,
        sets,
    );
    let next = state.build(backend);
    let published = state.published.get_mut();
    if published.as_ref() != Some(&next) {
        *published = Some(next.clone());
        pending.push(SliceUpdate::Market(Arc::new(next)));
    }
}

pub(crate) use intents::handle;

pub(crate) use events::on_event;
