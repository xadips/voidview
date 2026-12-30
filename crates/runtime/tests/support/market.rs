#[path = "../common/wait.rs"]
pub mod wait;
use wait::{WAIT, wait_until};
#[path = "../common/lock.rs"]
pub mod lock;
use lock::lock;
#[path = "../common/setup.rs"]
pub mod setup;
use setup::setup;
#[path = "../common/log.rs"]
pub mod log;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;

use local_store::{SnapshotInstant, SnapshotMeta};
use runtime::access::AccessMode;
use runtime::collection::{CollectionIntent, CollectionRow, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::market::{
    LinkState, MarketBackend, MarketIntent, MarketSlice, OrderRow, PresenceConnector, PresenceLink,
};
use runtime::{
    BackendError, Changes, Intent, IntentError, IntentId, Observation, Outcome, Runtime, Secret,
    SecretBacking, SecretError, SecretStore, SliceId, Subscription,
};
use serde_json::json;
use warframe_market::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method};
use warframe_status::Presence;

// ---------------------------------------------------------------------------------------------
// Doubles

struct ClearHold {
    entered: mpsc::Sender<()>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

/// A secret store with a handle the test keeps.
struct MemoryKeyring {
    held: Mutex<Option<Secret>>,
    fail: AtomicBool,
    panic_clear: AtomicBool,
    fail_after_store: AtomicBool,
    panic_after_store: AtomicBool,
    loads: AtomicUsize,
    hold_store: Mutex<Option<ClearHold>>,
    hold_clear: Mutex<Option<ClearHold>>,
}

impl MemoryKeyring {
    fn new(token: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            held: Mutex::new(token.map(Secret::new)),
            fail: AtomicBool::new(false),
            panic_clear: AtomicBool::new(false),
            fail_after_store: AtomicBool::new(false),
            panic_after_store: AtomicBool::new(false),
            loads: AtomicUsize::new(0),
            hold_store: Mutex::new(None),
            hold_clear: Mutex::new(None),
        })
    }

    fn token(&self) -> Option<String> {
        lock(&self.held).as_ref().map(|s| s.expose().to_owned())
    }

    fn hold_next_store(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *lock(&self.hold_store) = Some(ClearHold {
            entered: entered_tx,
            release: Mutex::new(Some(release_rx)),
        });
        (entered_rx, release_tx)
    }

    /// Blocks the next `clear` call after signalling `entered`, until the returned sender sends or
    /// drops.
    fn hold_next_clear(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *lock(&self.hold_clear) = Some(ClearHold {
            entered: entered_tx,
            release: Mutex::new(Some(release_rx)),
        });
        (entered_rx, release_tx)
    }
}

struct Keyring(Arc<MemoryKeyring>);

impl SecretStore for Keyring {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        if self.0.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        Ok(lock(&self.0.held).clone())
    }

    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        if let Some(hold) = lock(&self.0.hold_store).take() {
            let _ = hold.entered.send(());
            if let Some(release) = lock(&hold.release).take() {
                let _ = release.recv();
            }
        }
        if self.0.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        *lock(&self.0.held) = Some(secret.clone());
        assert!(
            !self.0.panic_after_store.load(Ordering::SeqCst),
            "scripted post-store panic"
        );
        if self.0.fail_after_store.load(Ordering::SeqCst) {
            return Err(SecretError("scripted post-store failure".into()));
        }
        Ok(())
    }

    fn clear(&self) -> Result<(), SecretError> {
        assert!(
            !self.0.panic_clear.load(Ordering::SeqCst),
            "scripted clear panic"
        );
        if let Some(hold) = lock(&self.0.hold_clear).take() {
            let _ = hold.entered.send(());
            if let Some(release) = lock(&hold.release).take() {
                let _ = release.recv();
            }
        }
        if self.0.fail.load(Ordering::SeqCst) {
            return Err(SecretError("keyring locked".into()));
        }
        lock(&self.0.held).take();
        Ok(())
    }

    fn backing(&self) -> SecretBacking {
        SecretBacking::Keyring
    }
}

type Reply = Result<MarketResponse, MarketError>;

struct Step {
    /// `None` panics, to prove a panicking transport fails its intent and nothing else.
    reply: Option<Reply>,
    hold: Option<mpsc::Receiver<()>>,
}

struct Seen {
    route: String,
    body: Option<String>,
    token: Option<String>,
}

/// Replies by route, in order; a route with nothing scripted is unreachable. Every request is
/// recorded, so a test can say what was never sent.
#[derive(Default)]
struct Scripted {
    routes: Mutex<HashMap<String, VecDeque<Step>>>,
    seen: Mutex<Vec<Seen>>,
    admission_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

fn route_of(request: &MarketRequest) -> String {
    let method = match request.method {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
    };
    let path = request
        .url
        .strip_prefix("https://api.warframe.market")
        .unwrap_or(&request.url);
    format!("{method} {path}")
}

impl Scripted {
    fn script(&self, route: &str, reply: Reply) {
        lock(&self.routes)
            .entry(route.to_owned())
            .or_default()
            .push_back(Step {
                reply: Some(reply),
                hold: None,
            });
    }

    /// The reply is withheld until the returned sender sends or drops.
    fn script_held(&self, route: &str, reply: Reply) -> mpsc::Sender<()> {
        let (release, hold) = mpsc::channel();
        lock(&self.routes)
            .entry(route.to_owned())
            .or_default()
            .push_back(Step {
                reply: Some(reply),
                hold: Some(hold),
            });
        release
    }

    fn script_panic(&self, route: &str) {
        lock(&self.routes)
            .entry(route.to_owned())
            .or_default()
            .push_back(Step {
                reply: None,
                hold: None,
            });
    }

    fn script_held_panic(&self, route: &str) -> mpsc::Sender<()> {
        let (release, hold) = mpsc::channel();
        lock(&self.routes)
            .entry(route.to_owned())
            .or_default()
            .push_back(Step {
                reply: None,
                hold: Some(hold),
            });
        release
    }

    fn count(&self, route: &str) -> usize {
        lock(&self.seen).iter().filter(|s| s.route == route).count()
    }

    fn total(&self) -> usize {
        lock(&self.seen).len()
    }

    fn wait_for(&self, route: &str, count: usize) {
        wait_until(route, || self.count(route) >= count);
    }

    fn bodies(&self, route: &str) -> Vec<String> {
        lock(&self.seen)
            .iter()
            .filter(|s| s.route == route)
            .filter_map(|s| s.body.clone())
            .collect()
    }

    fn tokens(&self, route: &str) -> Vec<Option<String>> {
        lock(&self.seen)
            .iter()
            .filter(|s| s.route == route)
            .map(|s| s.token.clone())
            .collect()
    }

    /// Whether anything that changes the account was sent.
    fn wrote(&self) -> bool {
        lock(&self.seen).iter().any(|s| {
            s.route.starts_with("POST /v2/")
                || s.route.starts_with("PATCH")
                || s.route.starts_with("DELETE")
        })
    }
}

struct Net(Arc<Scripted>);

impl MarketTransport for Net {
    fn send_controlled(
        &self,
        request: MarketRequest,
        control: &dyn warframe_market::RequestControl,
        mutation: bool,
    ) -> Reply {
        if mutation && let Some((entered, release)) = lock(&self.0.admission_gate).take() {
            entered.send(()).unwrap();
            release.recv_timeout(WAIT).unwrap();
        }
        if !control.admit() {
            return Err(MarketError::Unreachable);
        }
        self.send(request)
    }

    fn send(&self, request: MarketRequest) -> Reply {
        let route = route_of(&request);
        lock(&self.0.seen).push(Seen {
            route: route.clone(),
            body: request
                .body
                .as_ref()
                .map(|body| String::from_utf8_lossy(body).into_owned()),
            token: request
                .token
                .as_ref()
                .map(|token| token.expose().to_owned()),
        });
        let step = lock(&self.0.routes)
            .get_mut(&route)
            .and_then(VecDeque::pop_front);
        let Some(step) = step else {
            return Err(MarketError::Unreachable);
        };
        if let Some(hold) = step.hold {
            let _ = hold.recv();
        }
        step.reply.expect("scripted transport panic")
    }
}

fn ok(body: &str) -> Reply {
    Ok(MarketResponse {
        status: 200,
        authorization: None,
        body: body.as_bytes().to_vec(),
    })
}

fn ok_with(body: &str, authorization: &str) -> Reply {
    Ok(MarketResponse {
        status: 200,
        authorization: Some(authorization.to_owned().into()),
        body: body.as_bytes().to_vec(),
    })
}

fn status(code: u16) -> Reply {
    Ok(MarketResponse {
        status: code,
        authorization: None,
        body: Vec::new(),
    })
}

#[derive(Debug)]
struct FakeLink {
    committed: Mutex<Option<Presence>>,
    asked: Mutex<Vec<Presence>>,
    closed: Arc<AtomicBool>,
    panic_committed: AtomicBool,
    panic_close: AtomicBool,
    close_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl FakeLink {
    /// What the server would say it committed.
    fn commit(&self, status: Presence) {
        *lock(&self.committed) = Some(status);
    }

    fn asked(&self) -> Vec<Presence> {
        lock(&self.asked).clone()
    }
}

impl Drop for FakeLink {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

impl PresenceLink for FakeLink {
    fn committed(&self) -> Option<Presence> {
        assert!(
            !self.panic_committed.load(Ordering::SeqCst),
            "scripted watcher panic"
        );
        *lock(&self.committed)
    }

    fn set(&self, status: Presence) {
        lock(&self.asked).push(status);
    }

    fn close(&self) {
        if let Some((entered, release)) = lock(&self.close_gate).take() {
            entered.send(()).unwrap();
            release.recv_timeout(WAIT).unwrap();
        }
        assert!(
            !self.panic_close.load(Ordering::SeqCst),
            "scripted close panic"
        );
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakePresence {
    links: Mutex<Vec<(Weak<FakeLink>, Arc<AtomicBool>)>>,
    tokens: Mutex<Vec<String>>,
    connects: AtomicUsize,
    connect_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    new_close_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    panic_connect: AtomicBool,
    panic_new_close: AtomicBool,
}

impl FakePresence {
    fn link(&self, index: usize) -> Arc<FakeLink> {
        lock(&self.links)[index]
            .0
            .upgrade()
            .expect("link still open")
    }

    fn closed(&self, index: usize) -> Arc<AtomicBool> {
        Arc::clone(&lock(&self.links)[index].1)
    }

    fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }
}

impl PresenceConnector for FakePresence {
    fn connect(&self, token: &Secret, initial: Presence) -> Arc<dyn PresenceLink> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        lock(&self.tokens).push(token.expose().to_owned());
        if let Some((entered, release)) = lock(&self.connect_gate).take() {
            entered.send(()).unwrap();
            release.recv_timeout(WAIT).unwrap();
        }
        assert!(
            !self.panic_connect.load(Ordering::SeqCst),
            "scripted connector panic"
        );
        let closed = Arc::new(AtomicBool::new(false));
        let link = Arc::new(FakeLink {
            committed: Mutex::new(None),
            asked: Mutex::new(vec![initial]),
            closed: Arc::clone(&closed),
            panic_committed: AtomicBool::new(false),
            panic_close: AtomicBool::new(self.panic_new_close.load(Ordering::SeqCst)),
            close_gate: Mutex::new(lock(&self.new_close_gate).take()),
        });
        lock(&self.links).push((Arc::downgrade(&link), closed));
        link
    }
}

struct DirectMarket {
    recover_identity: bool,
    keyring: Keyring,
    net: Net,
    presence: Arc<FakePresence>,
}

impl MarketBackend for DirectMarket {
    fn recover_account_identity(&self) -> bool {
        self.recover_identity
    }
    fn secrets(&self) -> &dyn SecretStore {
        &self.keyring
    }

    fn secrets_note(&self) -> Option<String> {
        None
    }

    fn transport(&self) -> &dyn MarketTransport {
        &self.net
    }

    fn presence(&self) -> &dyn PresenceConnector {
        self.presence.as_ref()
    }
}

// ---------------------------------------------------------------------------------------------
// Harness

struct Probe {
    subscription: Subscription,
    wakes: mpsc::Receiver<()>,
    seen: HashSet<SliceId>,
    outcomes: Vec<(IntentId, Outcome)>,
}

impl Probe {
    fn new(runtime: &Runtime) -> Self {
        let (wake, wakes) = mpsc::channel();
        let subscription = runtime.subscribe(move || {
            let _ = wake.send(());
        });
        Self {
            subscription,
            wakes,
            seen: HashSet::new(),
            outcomes: Vec::new(),
        }
    }

    fn pull(&mut self) -> Changes {
        self.wakes.recv_timeout(WAIT).expect("no wake-up");
        let changes = self.subscription.changes();
        self.seen.extend(changes.changed());
        self.outcomes.extend(changes.outcomes.iter().cloned());
        changes
    }

    fn initial(&mut self) {
        while self.seen.len() < SliceId::ALL.len() {
            self.pull();
        }
    }

    fn finish(&mut self, id: IntentId) -> Outcome {
        loop {
            if let Some((_, outcome)) = self.outcomes.iter().find(|(i, o)| *i == id && o.is_final())
            {
                return outcome.clone();
            }
            self.pull();
        }
    }
}

const BRATON_PATH: &str = "/Lotus/Types/Recipes/Weapons/BratonPrimeBlueprint";
const BRATON_ID: &str = "54a73e65e779893a797fff33";
const MOD_PATH: &str = "/Lotus/Upgrades/Mods/Pistol/DualStat/CorruptedCritChanceFireRatePistol";
const MOD_ID: &str = "54ca39abe7798915c1c11e10";
const RELIC_BASE: &str = "/Lotus/Types/Game/Projections/T4VoidProjectionE";
const RELIC_ID: &str = "6054dd685221e30057500f63";
const SET_ID: &str = "54a73e65e779893a797ffef1";
/// A market item with no `gameRef`, of which the live table carries 35.
const RETIRED_ID: &str = "5program0000000000000000";

/// The shapes of `GET /v2/items` that selling and reconciliation care about: a plain part, a
/// ranked mod, a relic standing for four refinements, a set naming the built item, and a retired
/// entry with no path.
const ITEMS: &str = include_str!("../fixtures/market_items.json");

/// Before the snapshot below.
const ORDER_TIME: &str = "2026-07-30T10:00:00Z";
/// 2026-07-31T10:00:00Z, after `ORDER_TIME`.
const SNAPSHOT_TIME: i64 = 1_785_492_000;

#[derive(Clone)]
struct O {
    id: &'static str,
    item: &'static str,
    kind: &'static str,
    platinum: u32,
    quantity: u32,
    per_trade: u32,
    rank: Option<u32>,
    subtype: Option<&'static str>,
    visible: bool,
    updated: Option<&'static str>,
    charges: Option<u32>,
    amber_stars: Option<u32>,
    cyan_stars: Option<u32>,
}

fn sell(id: &'static str, item: &'static str, quantity: u32) -> O {
    O {
        id,
        item,
        kind: "sell",
        platinum: 12,
        quantity,
        per_trade: 1,
        rank: None,
        subtype: None,
        visible: true,
        updated: Some(ORDER_TIME),
        charges: None,
        amber_stars: None,
        cyan_stars: None,
    }
}

fn orders_json(orders: &[O]) -> String {
    let data: Vec<_> = orders
        .iter()
        .map(|o| {
            let mut value = json!({
                "id": o.id, "itemId": o.item, "type": o.kind, "platinum": o.platinum,
                "quantity": o.quantity, "perTrade": o.per_trade, "visible": o.visible,
            });
            if let Some(rank) = o.rank {
                value["rank"] = json!(rank);
            }
            if let Some(subtype) = o.subtype {
                value["subtype"] = json!(subtype);
            }
            if let Some(charges) = o.charges { value["charges"] = json!(charges); }
            if let Some(stars) = o.amber_stars { value["amberStars"] = json!(stars); }
            if let Some(stars) = o.cyan_stars { value["cyanStars"] = json!(stars); }
            if let Some(updated) = o.updated {
                value["updatedAt"] = json!(updated);
            }
            value
        })
        .collect();
    json!({"apiVersion": "0.25.0", "data": data, "error": null}).to_string()
}

fn held(path: &str, quantity: u32, rank: Option<u32>) -> CollectionRow {
    let id = match rank {
        Some(rank) => format!("{path}#{rank}"),
        None => path.to_owned(),
    };
    CollectionRow {
        name: "Item".into(),
        id,
        quantity,
        rank,
        max_rank: rank.map(|_| 5),
        ..CollectionRow::default()
    }
}

fn snapshot(seconds: i64) -> SnapshotMeta {
    SnapshotMeta::new(
        SnapshotInstant::from_unix_seconds(seconds).unwrap(),
        "build-for-test".to_owned(),
        "test-source".to_owned(),
    )
    .expect("snapshot meta")
}

struct ManagedInventory {
    read: InventoryRead,
    id: u32,
    pair_calls: Arc<AtomicUsize>,
    current: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
    running: Arc<AtomicUsize>,
    quantity_override: Arc<AtomicUsize>,
    history: bool,
}

impl runtime::collection::InventoryBackend for ManagedInventory {
    fn load_data(&self) -> Result<runtime::data::DataSlice, BackendError> {
        let balances = if self.history { vec![runtime::data::BalanceSample { at: 1, credits: Some(42), ..Default::default() }] } else { Vec::new() };
        Ok(runtime::data::DataSlice { balances, ..Default::default() })
    }
    fn load_saved(&self) -> Result<InventoryRead, BackendError> {
        Ok(self.read.clone())
    }
    fn market_pair_key(&self, identity: &str) -> Option<[u8; 32]> {
        self.pair_calls.fetch_add(1, Ordering::SeqCst);
        let mut key = [self.id as u8; 32];
        for (i, byte) in identity.bytes().enumerate() {
            key[i % 32] ^= byte;
        }
        Some(key)
    }
    fn manages_profiles(&self) -> bool {
        true
    }
    fn profile_id(&self) -> Option<u32> {
        Some(self.id)
    }
    fn acquire_inventory(&self, cancel: &runtime::CancelToken) -> Result<InventoryRead, BackendError> {
        self.running.fetch_add(1, Ordering::SeqCst);
        while self.hold.load(Ordering::SeqCst) && !cancel.is_cancelled() {
            thread::sleep(std::time::Duration::from_millis(1));
        }
        self.running.fetch_sub(1, Ordering::SeqCst);
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let mut read = self.read.clone();
        let quantity = self.quantity_override.load(Ordering::SeqCst);
        if quantity > 0 {
            for row in &mut read.rows {
                row.quantity = quantity as u32;
            }
        }
        read.profile = Some(runtime::collection::ProfileBinding(Arc::new(Self {
            read: self.read.clone(),
            id: self.current.load(Ordering::SeqCst) as u32,
            pair_calls: self.pair_calls.clone(),
            current: self.current.clone(),
            hold: self.hold.clone(),
            running: self.running.clone(),
            quantity_override: self.quantity_override.clone(),
            history: self.history,
        })));
        Ok(read)
    }
}

struct Builder {
    mode: AccessMode,
    rows: Vec<CollectionRow>,
    snapshot: Option<i64>,
    token: Option<&'static str>,
    catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    facts: Option<warframe_acquisition::MasteryFacts>,
    rivens: Option<warframe_acquisition::RivenHoldings>,
    history: bool,
    managed: bool,
    recover_identity: bool,
}

fn world() -> Builder {
    Builder {
        mode: AccessMode::Full,
        rows: Vec::new(),
        snapshot: Some(SNAPSHOT_TIME),
        token: Some("fake-token"),
        catalog: None,
        facts: None,
        rivens: None,
        history: false,
        managed: false,
        recover_identity: false,
    }
}

impl Builder {
    fn recover_identity(mut self) -> Self {
        self.recover_identity = true;
        self
    }

    fn managed(mut self) -> Self {
        self.managed = true;
        self
    }

    fn mode(mut self, mode: AccessMode) -> Self {
        self.mode = mode;
        self
    }

    fn rows(mut self, rows: Vec<CollectionRow>) -> Self {
        self.rows = rows;
        self
    }

    fn snapshot(mut self, seconds: Option<i64>) -> Self {
        self.snapshot = seconds;
        self
    }

    fn unlinked(mut self) -> Self {
        self.token = None;
        self
    }

    fn catalog(mut self, catalog: Arc<warframe_acquisition::CatalogIndex>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    fn facts(mut self, facts: warframe_acquisition::MasteryFacts) -> Self {
        self.facts = Some(facts);
        self
    }

    fn build(self) -> Harness {
        self.build_with_direct_store(false)
    }

    fn build_with_direct_store(self, direct_store: bool) -> Harness {
        let net = Arc::new(Scripted::default());
        let keyring = MemoryKeyring::new(self.token);
        let presence = Arc::new(FakePresence::default());
        let saved = InventoryRead {
            rows: self.rows,
            meta: self.snapshot.map(snapshot),
            saved_audit_id: Some(17),
            facts: self.facts.clone(),
            rivens: self.rivens,
            ..InventoryRead::default()
        };
        let mut fake = FakeBackend::new()
            .with_setup(setup(self.mode))
            .with_saved_read(saved.clone())
            .with_keyring(Box::new(Keyring(Arc::clone(&keyring))))
            .with_market_transport(Net(Arc::clone(&net)))
            .with_presence(Arc::clone(&presence) as Arc<dyn PresenceConnector>);
        fake.set_game_read(saved.clone());
        fake.set_saved_facts(self.facts.map(|facts| (17, facts)));
        if let Some(catalog) = self.catalog {
            fake = fake.with_catalog(catalog);
        }
        let fake = Arc::new(fake);
        let mut backends = fake.backends();
        let pair_calls = Arc::new(AtomicUsize::new(0));
        let current_profile = Arc::new(AtomicUsize::new(1));
        let managed_hold = Arc::new(AtomicBool::new(false));
        let managed_running = Arc::new(AtomicUsize::new(0));
        let managed_quantity = Arc::new(AtomicUsize::new(0));
        if self.managed {
            backends.inventory = Arc::new(ManagedInventory {
                read: saved,
                id: 1,
                pair_calls: pair_calls.clone(),
                current: current_profile.clone(),
                hold: managed_hold.clone(),
                running: managed_running.clone(),
                quantity_override: managed_quantity.clone(),
                history: self.history,
            });
        }
        if direct_store || self.recover_identity {
            backends.market = Arc::new(DirectMarket {
                recover_identity: self.recover_identity,
                keyring: Keyring(Arc::clone(&keyring)),
                net: Net(Arc::clone(&net)),
                presence: Arc::clone(&presence),
            });
        }
        let runtime = Runtime::start(backends).expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        Harness {
            fake,
            runtime,
            probe,
            net,
            keyring,
            presence,
            pair_calls,
            current_profile,
            managed_hold,
            managed_running,
            managed_quantity,
        }
    }
}

struct Harness {
    fake: Arc<FakeBackend>,
    runtime: Runtime,
    probe: Probe,
    net: Arc<Scripted>,
    keyring: Arc<MemoryKeyring>,
    presence: Arc<FakePresence>,
    pair_calls: Arc<AtomicUsize>,
    current_profile: Arc<AtomicUsize>,
    managed_hold: Arc<AtomicBool>,
    managed_running: Arc<AtomicUsize>,
    managed_quantity: Arc<AtomicUsize>,
}

impl Harness {
    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        self.probe.finish(id)
    }

    fn market(&self) -> Arc<MarketSlice> {
        Arc::clone(&self.runtime.snapshot().slices.market)
    }

    fn orders(&self) -> Vec<OrderRow> {
        self.market().orders.to_vec()
    }

    fn market_health(&self) -> runtime::BackendHealth {
        self.runtime.snapshot().slices.health.market.clone()
    }

    fn script_account(&self, orders: &[O]) {
        self.net.script("GET /v2/items", ok(ITEMS));
        self.net
            .script("GET /v2/orders/my", ok(&orders_json(orders)));
    }

    /// Loads the item table and the orders, as the first `RefreshOrders` of a session does.
    fn load(&mut self, orders: &[O]) {
        if self.runtime.snapshot().slices.setup.mode == AccessMode::Full {
            assert_eq!(self.run(CollectionIntent::RefreshInventory), Outcome::Done);
        }
        self.script_account(orders);
        assert_eq!(self.run(MarketIntent::RefreshOrders), Outcome::Done);
    }

    fn refresh(&mut self) -> Outcome {
        self.run(MarketIntent::RefreshOrders)
    }

    /// Reports through the monitor, which starts on its own thread.
    fn observe(&self, observation: Observation) {
        wait_until("the monitor to start", || {
            !self.fake.monitor_sinks().is_empty()
        });
        assert!(self.fake.monitor_sinks()[0].send(observation));
    }
}

fn refused(reason: &'static str) -> Outcome {
    Outcome::Failed(IntentError::Backend(BackendError::Refused(reason)))
}

fn market_error(error: MarketError) -> Outcome {
    Outcome::Failed(IntentError::Backend(BackendError::Market(error)))
}
