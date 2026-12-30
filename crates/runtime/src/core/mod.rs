//! The core thread, the [`Runtime`] handle and the [`Ctx`] module handlers work through.

mod trade_history;
use std::cell::Cell;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, mpsc};

use crate::access::{self, AccessBackend, AccessPolicy, AccessState};
use crate::arbitrations::{self, ArbitrationBackend};
use crate::collection::{self, CollectionState, Holdings, InventoryBackend};
use crate::hub::{Hub, SliceUpdate};
use crate::intent::{Intent, IntentError, IntentId, Outcome};
use crate::kiosk_poller::{self, KioskBackend, KioskPollerState};
use crate::market::{self, MarketBackend, MarketState};
use crate::model::{BackendError, BackendHealth, HealthSlice, HealthState};
use crate::monitor::{MonitorBackend, MonitorGeneration, ObservationSink};
use crate::overlay::OverlayBackend;
use crate::reward_session::{self, RewardBackend, RewardSessionState};
use crate::rivens::{self, RivensState};
use crate::selling::{self, SellingState};
use crate::slices::SliceCache;
use crate::worker::{CancelToken, Capability, WorkerId, Workers};
use crate::worldstate::{self, WorldstateBackend, WorldstateState};

macro_rules! ctx {
    ($core:expr) => {
        Ctx {
            hub: &$core.hub,
            commands: &$core.commands,
            workers: &mut $core.workers,
            health: &mut $core.health,
            pending: &mut $core.pending,
            outcomes: &mut $core.outcomes,
            policy: $core.access.policy(),
        }
    };
}

mod dispatch;
mod policy;
mod profiles;
mod shutdown;
mod workers;

pub use runtime_api::Observation;
pub use shutdown::Runtime;

/// The outside world, one trait per module so each downstream chunk owns its own seam.
#[derive(Clone)]
pub struct Backends {
    pub access: Arc<dyn AccessBackend>,
    pub inventory: Arc<dyn InventoryBackend>,
    pub market: Arc<dyn MarketBackend>,
    pub monitor: Arc<dyn MonitorBackend>,
    pub worldstate: Arc<dyn WorldstateBackend>,
    pub arbitrations: Arc<dyn ArbitrationBackend>,
    pub reward_session: Arc<dyn RewardBackend>,
    pub kiosk_poller: Arc<dyn KioskBackend>,
}

/// The latest saved profile and its read-only inventory.
pub type AutoProfileRead = Option<(u32, collection::ProfileBinding, collection::InventoryRead)>;

/// A worker's result, routed to the module that spawned it.
#[derive(Debug)]
pub enum Event {
    Access(access::Event),
    Collection(collection::Event),
    Data(crate::data::Event),
    ProfileList {
        generation: u64,
        sequence: u64,
        result: Result<Vec<u32>, BackendError>,
    },
    ProfileOpened {
        generation: u64,
        id: u32,
        intent: IntentId,
        result: Box<Result<(collection::ProfileBinding, collection::InventoryRead), BackendError>>,
    },
    AutoProfileOpened {
        generation: u64,
        result: Box<Result<AutoProfileRead, BackendError>>,
    },
    KioskPoller(kiosk_poller::Event),
    Market(market::Event),
    Overlay {
        generation: u64,
        result: Result<(), BackendError>,
    },
    RewardSession(reward_session::Event),
    Rivens(rivens::Event),
    Selling(selling::Event),
    Worldstate(worldstate::Event),
    Arbitrations(arbitrations::Event),
}

thread_local! {
    /// True on the core thread and on workers. Shutdown from either must not wait for the core,
    /// which may be joining the very thread asking.
    static RUNTIME_THREAD: Cell<bool> = const { Cell::new(false) };
}

pub(crate) enum Command {
    Intent(IntentId, Intent),
    /// Stamped with the generation of the monitor that sent it.
    Observation(u64, Observation),
    Worker(WorkerId, Result<Event, Event>),
    ArbitrationsUpdated(Box<arbitrations::ArbitrationSlice>),
    WorldstateStarted(i64),
    WorldstateCached(Box<worldstate::CachedWorldstate>),
    CatalogObservation(collection::CatalogObservation),
    /// An upgrade's save has completed; its existing monitor may now be retired.
    UpgradeSaved(IntentId),
    OverlayReady(u64, Result<(), BackendError>),
    Flush(mpsc::SyncSender<()>),
    Shutdown,
}

/// Module handler context. Slice updates and final outcomes are queued until derived slices are
/// current; the core publishes them together before exposing outcomes.
pub struct Ctx<'a> {
    hub: &'a Hub,
    commands: &'a mpsc::Sender<Command>,
    workers: &'a mut Workers,
    health: &'a mut HealthSlice,
    pending: &'a mut Vec<SliceUpdate>,
    outcomes: &'a mut Vec<(IntentId, Outcome)>,
    policy: AccessPolicy,
}

impl Ctx<'_> {
    /// The policy in force when this intent or event arrived.
    pub fn policy(&self) -> AccessPolicy {
        self.policy
    }

    /// Queue a slice update for the command's batch publish.
    pub fn publish(&mut self, update: SliceUpdate) {
        self.pending.push(update);
    }

    /// Queue the final outcome of an accepted intent.
    pub fn complete(&mut self, intent: IntentId, outcome: Outcome) {
        self.outcomes.push((intent, outcome));
    }

    /// Update health and queue a slice only when it changes.
    pub fn update_health(&mut self, change: impl FnOnce(&mut HealthSlice)) {
        let mut next = self.health.clone();
        change(&mut next);
        if next != *self.health {
            *self.health = next;
            self.pending
                .push(SliceUpdate::Health(Arc::new(self.health.clone())));
        }
    }

    /// Runs `job` on a new worker thread; its event comes back to this module's `on_event`.
    /// Refused when the current policy prohibits `capability`. If the worker is stopped by a
    /// downgrade, `intent` fails with `Cancelled` and the worker's event is dropped.
    pub fn spawn(
        &mut self,
        name: &str,
        capability: Capability,
        intent: Option<IntentId>,
        on_panic: Event,
        job: impl FnOnce(&CancelToken) -> Event + Send + 'static,
    ) -> Result<(), IntentError> {
        if !self.policy.allows(capability) {
            return Err(IntentError::Denied(
                "the current access mode prohibits this work",
            ));
        }
        let commands = self.commands.clone();
        self.workers
            .spawn(name, capability, intent, move |id, cancel| {
                RUNTIME_THREAD.set(true);
                let result = panic::catch_unwind(AssertUnwindSafe(|| job(&cancel)));
                let _ = commands.send(Command::Worker(id, result.map_err(|_| on_panic)));
            })
            .map(|_| ())
            .map_err(|_| IntentError::Spawn)
    }

    pub(crate) fn command_sender(&self) -> mpsc::Sender<Command> {
        self.commands.clone()
    }

    pub(crate) fn retire_for_transition(
        &mut self,
        policy: AccessPolicy,
        mode_change: bool,
        retire_capture: bool,
        retire_overlay: bool,
    ) -> crate::worker::Retiring {
        self.workers
            .retire(retains(policy, mode_change, retire_capture, retire_overlay))
    }

    pub(crate) fn restore_retired(&mut self, retiring: crate::worker::Retiring) {
        self.workers.restore_retired(retiring);
    }

    pub(crate) fn cancel_retained(
        &mut self,
        policy: AccessPolicy,
        mode_change: bool,
        retire_capture: bool,
        retire_overlay: bool,
    ) {
        self.workers
            .cancel_retained(retains(policy, mode_change, retire_capture, retire_overlay));
    }

    /// Cancels and joins every worker of `capability`, whatever the policy says.
    pub(crate) fn stop_capability(&mut self, capability: Capability) {
        for intent in self.workers.cancel_and_join(|c| c == capability) {
            self.hub
                .record(intent, Outcome::Failed(IntentError::Cancelled));
        }
    }

    pub(crate) fn sink(&self, generation: MonitorGeneration) -> ObservationSink {
        {
            let commands = self.commands.clone();
            let id = generation.id();
            ObservationSink::new(id, move |observation| {
                let mut queued = false;
                let current = generation.publish(|| {
                    queued = commands.send(Command::Observation(id, observation)).is_ok();
                });
                current && queued
            })
        }
    }
}

struct Core {
    hub: Arc<Hub>,
    commands: mpsc::Sender<Command>,
    backends: Backends,
    profile_root: Option<Arc<dyn collection::InventoryBackend>>,
    market_pair: Option<[u8; 32]>,
    market_pair_stamp: Option<(u64, Option<u64>, u64)>,
    pending_profile_read: Option<(Event, bool, Option<IntentId>)>,
    pending_profile_open: Option<(u32, IntentId, u64)>,
    profile_list_sequence: u64,
    pending_auto_profile: Option<u64>,
    auto_profile_requested: Option<u64>,
    manual_profile_open: bool,
    overlay: Option<Arc<dyn OverlayBackend>>,
    overlay_auto: bool,
    overlay_generation: u64,
    overlay_ready: bool,
    overlay_restart: bool,
    overlay_pending: Vec<IntentId>,
    workers: Workers,
    health: HealthSlice,
    portal_generation: Option<u64>,
    access: AccessState,
    collection: CollectionState,
    data: crate::data::DataState,
    market: MarketState,
    worldstate: WorldstateState,
    rivens: RivensState,
    selling: SellingState,
    reward_session: RewardSessionState,
    kiosk_poller: KioskPollerState,
    riven_cycle_sequence: u64,
    riven_chat_sequence: u64,
    trade_sales: crate::market::TradeSales,
    trade_sales_scope: Option<(u64, u64)>,
    trade_sales_since: u64,
    trade_sales_seen: std::collections::VecDeque<(u64, u64)>,
    trade_sales_sequence: u64,
    whisper_sequence: u64,
    whisper_enabled_since: Option<std::time::Instant>,
    relic_picker_sequence: u64,
    overlay_scan_sequence: u64,
    cache: SliceCache,
    pending: Vec<SliceUpdate>,
    outcomes: Vec<(IntentId, Outcome)>,
}

/// Market and Selling must use the same current-generation inventory evidence.
/// Which workers a transition retires: those the policy no longer allows, the presence monitor on
/// a mode change, and screen capture when it is being released.
fn retains(
    policy: AccessPolicy,
    mode_change: bool,
    retire_capture: bool,
    retire_overlay: bool,
) -> impl FnMut(Capability) -> bool {
    move |capability| {
        !policy.allows(capability)
            || (mode_change && capability == Capability::ProcessPresence)
            || (retire_capture && capability == Capability::Capture)
            || (retire_overlay && capability == Capability::Overlay)
    }
}

/// The game stopped being a trustworthy source: sold-row evidence is lost and in-flight inventory
/// reads are stale.
fn inventory_lost(selling: &mut SellingState, collection: &mut CollectionState) {
    selling::on_game_lost(selling);
    collection.invalidate_inventory_reads();
}

fn market_holdings<'a>(collection: &'a CollectionState, selling: &SellingState) -> Holdings<'a> {
    let mut holdings = collection.holdings();
    holdings.verified = selling.inventory_verified(holdings.verified);
    holdings
}

impl Core {
    fn new(
        hub: Arc<Hub>,
        commands: mpsc::Sender<Command>,
        backends: Backends,
        overlay: Option<Arc<dyn OverlayBackend>>,
        overlay_auto: bool,
    ) -> Self {
        let profile_root = backends
            .inventory
            .manages_profiles()
            .then(|| backends.inventory.clone());
        let (access, access_error) = AccessState::load(&*backends.access);
        let (collection, collection_error) = CollectionState::load(&*backends.inventory);
        let health = HealthSlice {
            runtime: BackendHealth::new(HealthState::Ready, "Runtime running"),
            database: match access_error.or(collection_error) {
                Some(error) => BackendHealth::new(HealthState::Degraded, error.to_string()),
                None => BackendHealth::new(HealthState::Ready, "Local store available"),
            },
            ..HealthSlice::default()
        };
        let cache = SliceCache::new(access.policy());
        let whisper_enabled_since = access
            .slice()
            .preferences
            .whisper_notifications
            .then(std::time::Instant::now);
        Self {
            hub,
            commands,
            backends,
            profile_root,
            market_pair: None,
            market_pair_stamp: None,
            pending_profile_read: None,
            pending_profile_open: None,
            profile_list_sequence: 0,
            pending_auto_profile: None,
            auto_profile_requested: None,
            manual_profile_open: false,
            overlay,
            overlay_auto,
            overlay_generation: 0,
            overlay_ready: false,
            overlay_restart: false,
            overlay_pending: Vec::new(),
            workers: Workers::default(),
            health,
            portal_generation: None,
            access,
            collection,
            data: crate::data::DataState::default(),
            market: MarketState::default(),
            worldstate: WorldstateState::default(),
            rivens: RivensState::default(),
            selling: SellingState::default(),
            reward_session: RewardSessionState::default(),
            kiosk_poller: KioskPollerState::default(),
            riven_cycle_sequence: 0,
            riven_chat_sequence: 0,
            trade_sales: Default::default(),
            trade_sales_scope: None,
            trade_sales_since: 0,
            trade_sales_seen: Default::default(),
            trade_sales_sequence: 0,
            whisper_sequence: 0,
            whisper_enabled_since,
            relic_picker_sequence: 0,
            overlay_scan_sequence: 0,
            cache,
            pending: Vec::new(),
            outcomes: Vec::new(),
        }
    }

    fn refresh_portal_status(&mut self) {
        // A transition may already have withdrawn access while its cleanup is still joining.
        // Do not consume a generation from that retiring session.
        let allowed = self.access.policy().capture_screen;
        if allowed && (self.access.transition_pending() || self.access.suspended()) {
            return;
        }
        let generation = if allowed {
            self.backends.access.portal_capture_generation()
        } else {
            None
        };
        let status = if allowed {
            self.backends.access.portal_capture_status()
        } else {
            None
        };
        if self.health.portal_capture != status {
            self.health.portal_capture = status;
            self.pending
                .push(SliceUpdate::Health(Arc::new(self.health.clone())));
        }
        if generation != self.portal_generation {
            let previous = self.portal_generation;
            self.portal_generation = generation;
            if previous.is_some() || generation.is_some() {
                self.invalidate_overlay_scans();
                let backend = self.backends.kiosk_poller.clone();
                let mut ctx = ctx!(self);
                reward_session::on_policy(
                    &mut self.reward_session,
                    AccessPolicy::COMPANION,
                    &mut ctx,
                );
                kiosk_poller::on_source_change(&mut self.kiosk_poller, &backend, &mut ctx);
            }
        }
    }

    fn publish_all(&mut self) {
        self.cache.mastery(&self.collection.mastery_inputs());
        self.hub.publish([
            SliceUpdate::Setup(Arc::new(self.access.slice())),
            SliceUpdate::Collection(self.collection.initial_slice()),
            SliceUpdate::Mastery(self.cache.current()),
            SliceUpdate::Reward(Arc::default()),
            SliceUpdate::Kiosk(Arc::default()),
            SliceUpdate::RivenCycle(Arc::default()),
            SliceUpdate::RivenChat(Arc::default()),
            SliceUpdate::Whisper(Arc::default()),
            SliceUpdate::OverlayScan(Arc::default()),
            SliceUpdate::OverlayScanStatus(Arc::default()),
            SliceUpdate::Market(Arc::new(self.market.slice(&*self.backends.market))),
            SliceUpdate::TradeSales(Arc::default()),
            SliceUpdate::Health(Arc::new(self.health.clone())),
            SliceUpdate::Worldstate(Arc::default()),
            SliceUpdate::Arbitrations(Arc::default()),
            SliceUpdate::Rivens(self.rivens.initial_slice()),
            SliceUpdate::Selling(self.selling.initial_slice()),
            SliceUpdate::Data(Arc::default()),
            SliceUpdate::RelicPicker(Arc::default()),
        ]);
    }

    fn sync_trade_sales_scope(&mut self) {
        let profile = crate::data::profile(&self.data);
        let eligible = self.access.mode() == crate::access::AccessMode::Full
            && !self.access.transition_pending()
            && !self.access.suspended()
            && self.access.slice().preferences.trade_sale_prompts
            && matches!(
                profile.mode,
                crate::data::ProfileMode::Live | crate::data::ProfileMode::Unmanaged
            );
        let scope = eligible.then_some((profile.generation, self.market.credential_generation()));
        if self.trade_sales_scope != scope {
            self.trade_sales_scope = scope;
            self.trade_sales_since = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_add(1);
            if !self.trade_sales.events.is_empty() {
                self.trade_sales.events.clear();
                self.pending
                    .push(SliceUpdate::TradeSales(Arc::new(self.trade_sales.clone())));
            }
        }
    }

    fn observe_trade_sale(&mut self, event: &runtime_api::CompletedTrade) {
        self.sync_trade_sales_scope();
        let key = (event.at, event.uptime_ms);
        if self.trade_sales_seen.contains(&key) {
            return;
        }
        self.trade_sales_seen.push_back(key);
        if self.trade_sales_seen.len() > 256 {
            self.trade_sales_seen.pop_front();
        }
        let Some((profile_generation, account_generation)) = self.trade_sales_scope else {
            return;
        };
        if event.at < self.trade_sales_since {
            return;
        }
        if !crate::market::trade_sales::cash_received(&event.received) {
            return;
        }
        let platinum = |items: &[(String, u32)]| {
            items
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("platinum"))
                .fold(0u64, |sum, (_, n)| sum.saturating_add(u64::from(*n)))
        };
        let Some(net) = platinum(&event.received)
            .checked_sub(platinum(&event.offered))
            .filter(|n| *n > 0)
        else {
            return;
        };
        let offered: Vec<_> = event
            .offered
            .iter()
            .filter(|(name, count)| !name.eq_ignore_ascii_case("platinum") && *count > 0)
            .cloned()
            .collect();
        if offered.is_empty() {
            return;
        }
        self.trade_sales_sequence = self.trade_sales_sequence.wrapping_add(1);
        self.trade_sales.events.push(crate::market::TradeSale {
            sequence: self.trade_sales_sequence,
            at: event.at,
            known_order_ids: self.market.known_order_ids(event.at),
            profile_generation,
            account_generation,
            offered,
            platinum: net,
        });
        if self.trade_sales.events.len() > 32 {
            self.trade_sales.events.remove(0);
        }
        self.pending
            .push(SliceUpdate::TradeSales(Arc::new(self.trade_sales.clone())));
    }

    /// Publish derived slices before exposing outcomes.
    fn refresh_derived(&mut self) {
        self.sync_trade_sales_scope();
        let mastery = self
            .cache
            .mastery(&self.collection.mastery_inputs())
            .map(SliceUpdate::Mastery);
        let holdings = market_holdings(&self.collection, &self.selling);
        market::on_derived(
            &mut self.market,
            &*self.backends.market,
            holdings,
            self.access.policy(),
            selling::set_details(&self.selling),
            self.health.game_running,
            &mut self.pending,
        );
        selling::on_derived(
            &mut self.selling,
            self.collection.selling_inputs(),
            &mut self.pending,
        );
        let prices_changed = {
            let backends = self.backends.clone();
            let mut ctx = ctx!(self);
            selling::start_set_fetch(&mut self.selling, &self.market, &backends.market, &mut ctx);
            selling::start_mastery_quotes(
                &mut self.selling,
                &self.market,
                &backends.market,
                &mut ctx,
            )
        };
        if prices_changed {
            selling::on_derived(
                &mut self.selling,
                self.collection.selling_inputs(),
                &mut self.pending,
            );
        }
        rivens::on_derived(
            &mut self.rivens,
            self.collection.rivens(),
            self.collection.saved_rivens(),
            &mut self.pending,
        );
        if !self.pending.is_empty() || mastery.is_some() {
            self.hub.publish(self.pending.drain(..).chain(mastery));
        }
        for (intent, outcome) in self.outcomes.drain(..) {
            self.hub.record(intent, outcome);
        }
    }

    fn select_saved_profile(&mut self, id: u32, intent: IntentId) -> Outcome {
        let Some(root) = self.profile_root.clone() else {
            return Outcome::Failed(IntentError::Denied("account profiles are unavailable"));
        };
        let status = crate::data::profile(&self.data).clone();
        if !self.access.policy().acquire_inventory
            || !matches!(
                status.mode,
                crate::data::ProfileMode::Waiting | crate::data::ProfileMode::Saved
            )
        {
            return Outcome::Failed(IntentError::Denied("saved profile is unavailable"));
        }
        self.profile_boundary(crate::data::ProfileMode::Waiting);
        let generation = crate::data::profile(&self.data).generation;
        self.manual_profile_open = true;
        if self.workers.has_retired(Capability::ProcessMemory) {
            self.pending_profile_open = Some((id, intent, generation));
            return Outcome::Accepted;
        }
        let outcome = self.launch_saved_profile(root, id, intent, generation);
        if outcome != Outcome::Accepted {
            self.manual_profile_open = false;
        }
        outcome
    }

    fn launch_saved_profile(
        &mut self,
        root: Arc<dyn collection::InventoryBackend>,
        id: u32,
        intent: IntentId,
        generation: u64,
    ) -> Outcome {
        let mut ctx = ctx!(self);
        let failure = Event::ProfileOpened {
            generation,
            id,
            intent,
            result: Box::new(Err(BackendError::Refused(
                "saved profile could not be opened",
            ))),
        };
        match ctx.spawn(
            "profile-open",
            Capability::ProcessMemory,
            Some(intent),
            failure,
            move |_| {
                let result = root.open_saved_profile(id).and_then(|binding| {
                    if binding.0.profile_id() != Some(id) {
                        return Err(BackendError::Refused("saved profile is unavailable"));
                    }
                    let saved = binding.0.load_saved()?;
                    Ok((binding, saved))
                });
                Event::ProfileOpened {
                    generation,
                    id,
                    intent,
                    result: Box::new(result),
                }
            },
        ) {
            Ok(()) => Outcome::Accepted,
            Err(error) => Outcome::Failed(error),
        }
    }

    fn refresh_profiles(&mut self) {
        let Some(root) = self.profile_root.clone() else {
            return;
        };
        if !self.access.policy().acquire_inventory {
            return;
        }
        let generation = crate::data::profile(&self.data).generation;
        self.profile_list_sequence = self.profile_list_sequence.wrapping_add(1);
        let sequence = self.profile_list_sequence;
        let mut ctx = ctx!(self);
        let _ = ctx.spawn(
            "profile-list",
            Capability::ProcessMemory,
            None,
            Event::ProfileList {
                generation,
                sequence,
                result: Err(BackendError::Refused("saved profiles could not be listed")),
            },
            move |_| Event::ProfileList {
                generation,
                sequence,
                result: root.profile_ids(),
            },
        );
    }

    /// Keep a display-only copy of the active inventory while verifying a refresh.
    fn profile_refresh_boundary(&mut self) {
        let preview =
            if crate::data::profile(&self.data).mode == crate::data::ProfileMode::Verifying {
                self.selling.existing_profile_preview()
            } else if self.access.policy().acquire_inventory
                && matches!(
                    crate::data::profile(&self.data).mode,
                    crate::data::ProfileMode::Live | crate::data::ProfileMode::Saved
                )
                && crate::data::profile(&self.data).id.is_some()
            {
                self.collection.selling_profile_preview()
            } else {
                None
            };
        self.profile_boundary(crate::data::ProfileMode::Verifying);
        self.selling.set_profile_preview(preview);
    }

    fn profile_boundary(&mut self, mode: crate::data::ProfileMode) {
        let Some(root) = self.profile_root.clone() else {
            return;
        };
        self.manual_profile_open = false;
        self.pending_auto_profile = None;
        self.auto_profile_requested = None;
        if let Some((_, intent, _)) = self.pending_profile_open.take() {
            self.outcomes
                .push((intent, Outcome::Failed(IntentError::Cancelled)));
        }
        if let Some((_, _, Some(intent))) = self.pending_profile_read.take() {
            self.outcomes
                .push((intent, Outcome::Failed(IntentError::Cancelled)));
        }
        self.market.retire_profile_writes();
        self.market_pair = None;
        self.market_pair_stamp = None;
        self.workers
            .cancel_retained(|cap| cap == Capability::ProcessMemory);
        self.collection.abort_profile_reads();
        self.collection.rebind(collection::InventoryRead::default());
        self.backends.inventory = root.clone();
        self.selling = self.selling.retain_public();
        self.rivens.withdraw_profile();
        self.invalidate_overlay_scans();
        let mut status = crate::data::profile(&self.data).clone();
        status.generation = status.generation.wrapping_add(1);
        status.mode = mode;
        status.id = None;
        if !self.access.policy().acquire_inventory {
            status.available.clear();
        }
        let mut ctx = ctx!(self);
        crate::data::withdraw(&mut self.data, &mut ctx);
        crate::data::set_profile(&mut self.data, status, &mut ctx);
        collection::publish_profile(&mut self.collection, &mut ctx);
        self.refresh_profiles();
    }

    fn refresh_stale_items(&mut self) {
        let mut ctx = ctx!(self);
        collection::refresh_stale(&mut self.collection, &self.backends.inventory, &mut ctx);
    }

    fn startup(&mut self) {
        access::apply_policy_health(&mut self.health, self.access.policy());
        if self.profile_root.is_some() {
            let status = crate::data::ProfileStatus {
                mode: crate::data::ProfileMode::Waiting,
                ..Default::default()
            };
            let mut ctx = ctx!(self);
            crate::data::set_profile(&mut self.data, status, &mut ctx);
        }
        self.publish_all();
        self.refresh_profiles();
        self.restore_latest_profile();
        {
            let backends = self.backends.clone();
            let mut ctx = ctx!(self);
            access::on_policy(
                &mut self.access,
                &backends.monitor,
                &backends.access,
                &mut ctx,
            );
            if ctx.policy().acquire_inventory && !backends.inventory.manages_profiles() {
                let _ = crate::data::refresh(
                    &mut self.data,
                    backends.inventory.clone(),
                    None,
                    &mut ctx,
                );
            }
            collection::on_start(&mut self.collection, &backends.inventory, &mut ctx);
            rivens::on_start(&mut self.rivens, &backends.inventory, &mut ctx);
            worldstate::on_start(&mut self.worldstate, &backends.worldstate, &mut ctx);
            arbitrations::on_start(&backends.arbitrations, &mut ctx);
        }
        self.refresh_portal_status();
        self.refresh_derived();
        if self.overlay_auto && self.access.policy().show_overlays {
            let _ = self.start_overlay(None, false);
        }
    }

    fn run(mut self, commands: &mpsc::Receiver<Command>, closed: &Mutex<Option<IntentError>>) {
        RUNTIME_THREAD.set(true);
        let startup = panic::catch_unwind(AssertUnwindSafe(|| {
            self.startup();
        }));
        let mut failure = startup.is_err();
        let mut current = None;
        let mut next_item_check = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !failure {
            if item_check_due(&mut next_item_check, std::time::Instant::now()) {
                let result = panic::catch_unwind(AssertUnwindSafe(|| self.refresh_stale_items()));
                if result.is_err() {
                    failure = true;
                    break;
                }
            }
            let command = match commands.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.refresh_portal_status();
                    self.refresh_derived();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if matches!(command, Command::Shutdown) {
                break;
            }
            current = match &command {
                Command::Intent(id, _) => Some(*id),
                _ => None,
            };
            let result = panic::catch_unwind(AssertUnwindSafe(|| {
                match command {
                    Command::Intent(id, intent) => self.intent(id, intent, false),
                    Command::Observation(generation, observation) => {
                        self.observation(generation, observation);
                    }
                    Command::Worker(id, result) => self.worker(id, result),
                    Command::CatalogObservation(observation) => {
                        let mut ctx = ctx!(self);
                        collection::on_catalog_observation(
                            &mut self.collection,
                            &self.backends.inventory,
                            observation,
                            &mut ctx,
                        );
                    }
                    Command::ArbitrationsUpdated(slice) => {
                        self.pending
                            .push(SliceUpdate::Arbitrations(Arc::new(*slice)));
                    }
                    Command::WorldstateCached(cached) => {
                        let mut ctx = ctx!(self);
                        worldstate::on_cached(&mut self.worldstate, *cached, &mut ctx);
                    }
                    Command::WorldstateStarted(at_ms) => {
                        let mut ctx = ctx!(self);
                        worldstate::on_started(&mut self.worldstate, at_ms, &mut ctx);
                    }
                    Command::OverlayReady(generation, result) => {
                        self.overlay_ready(generation, result)
                    }
                    Command::UpgradeSaved(id) => {
                        let mut ctx = ctx!(self);
                        access::on_upgrade_saved(&mut self.access, id, &mut ctx);
                    }
                    Command::Flush(reply) => {
                        let _ = reply.send(());
                        return;
                    }
                    Command::Shutdown => unreachable!("shutdown handled above"),
                }
                self.refresh_portal_status();
                self.refresh_derived();
                while let Some((id, intent)) = self.access.next_ready() {
                    self.intent(id, Intent::Access(intent), true);
                    self.refresh_derived();
                }
            }));
            if result.is_err() {
                failure = true;
            } else {
                current = None;
            }
        }
        self.finish_shutdown(failure, current, commands, closed);
    }
}

// Advance from the current time, so resuming from sleep never catches up missed checks.
fn item_check_due(deadline: &mut std::time::Instant, now: std::time::Instant) -> bool {
    if now < *deadline {
        return false;
    }
    *deadline = now + std::time::Duration::from_secs(60);
    true
}

#[cfg(test)]
mod item_check_tests {
    use super::*;

    #[test]
    fn periodic_check_runs_after_idle_or_busy_time_without_catch_up() {
        let start = std::time::Instant::now();
        let mut deadline = start + std::time::Duration::from_secs(60);
        assert!(!item_check_due(&mut deadline, start));
        let late = start + std::time::Duration::from_secs(3600);
        assert!(item_check_due(&mut deadline, late));
        assert!(!item_check_due(&mut deadline, late));
        assert!(item_check_due(
            &mut deadline,
            late + std::time::Duration::from_secs(60)
        ));
    }
}
