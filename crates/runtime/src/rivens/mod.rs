//! Riven inventory and grades from DE's public export and the community sheet. Owned rivens exist
//! only in Full mode: normalized observations may be saved locally and are withdrawn on downgrade.
//! Public data refreshes on network workers in every mode and is cached for seven days.
//!
//! The slice includes filtered and unreadable rivens, veiled stacks, challenges and source health;
//! it changes only when inputs or the query change. Without the export, roll grades remain; without
//! the sheet, the verdict is `Ungraded`. Refresh failures retain cached data and update health.
//! `SetQuery` runs synchronously; `RefreshData` joins active fetches and fails without a source.

pub mod fake;
mod handlers;
mod query;
mod saved;
pub use saved::SavedRivens;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use riven::{
    Context, Graded, ParseError, Rating, Revealed, Riven, RivenClass, RivenExport, RivenKey, Sheet,
};
use warframe_acquisition::RivenHoldings;

pub(crate) use handlers::{handle, on_event, on_refresh_item_data, on_start};
pub use query::{RivensQuery, RivensSort};
/// The model, formula, grades and sheet, for consumers that do not depend on the crate.
pub use riven as data;

use crate::hub::SliceUpdate;
use crate::intent::IntentId;
use crate::model::BackendError;
use crate::worker::CancelToken;

/// How old the export and the sheet may be before they are refetched.
pub const DATA_MAX_AGE: u64 = 7 * 24 * 3600;

/// What `RefreshData` says when the backend has no riven data source.
pub const NO_SOURCE: &str = "this backend has no riven data source";

/// Data with the time it was fetched.
#[derive(Debug)]
pub struct Stamped<T> {
    pub data: Arc<T>,
    pub fetched_unix: u64,
    /// Last-Modified of the two validated Export files, upgrades then weapons.
    pub export_modified_unix: [Option<u64>; 2],
}

impl<T> Clone for Stamped<T> {
    fn clone(&self) -> Self {
        Self {
            data: Arc::clone(&self.data),
            fetched_unix: self.fetched_unix,
            export_modified_unix: self.export_modified_unix,
        }
    }
}

/// The grading data a backend can read from disk and fetch from the network. Every method that
/// does I/O runs on a `Network` worker, and those that wait on the network poll `cancel`.
pub trait RivenData: Send + Sync {
    /// Now, as Unix seconds; the clock staleness is judged by.
    fn now_unix(&self) -> u64 {
        platform::unix_now().unwrap_or(0)
    }

    /// Whether a network refresh can be attempted.
    fn network_available(&self) -> bool {
        true
    }

    fn cached_attempt(&self, _source: Source) -> Option<crate::collection::DatasetAttempt> {
        None
    }
    fn save_attempt(&self, _source: Source, _attempt: crate::collection::DatasetAttempt) {}

    /// The export on disk, if a valid one is saved.
    fn cached_export(&self) -> Option<Stamped<RivenExport>>;
    /// The sheet on disk, if a valid one is saved.
    fn cached_sheet(&self) -> Option<Stamped<Sheet>>;

    /// Downloads, parses and saves the export. The error text reaches the health row, so it never
    /// carries a URL with credentials (there are none) or a response body.
    fn fetch_export(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<RivenExport>, BackendError>;
    fn fetch_sheet(
        &self,
        now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<Sheet>, BackendError>;
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Source {
    Export,
    Sheet,
}

impl Source {
    const ALL: [Self; 2] = [Self::Export, Self::Sheet];

    const fn noun(self) -> &'static str {
        match self {
            Self::Export => "riven base values",
            Self::Sheet => "good-roll sheet",
        }
    }
}

/// What the caches held when the runtime started.
#[derive(Debug)]
pub struct Cached {
    value: CachedValue,
    attempt: Option<crate::collection::DatasetAttempt>,
}

#[derive(Debug)]
enum CachedValue {
    Export(Option<Stamped<RivenExport>>),
    Sheet(Option<Stamped<Sheet>>),
}

impl Cached {
    const fn source(&self) -> Source {
        match &self.value {
            CachedValue::Export(_) => Source::Export,
            CachedValue::Sheet(_) => Source::Sheet,
        }
    }
}

/// How a refresh ended.
#[derive(Debug)]
pub enum Fetched {
    Export(Result<Stamped<RivenExport>, BackendError>),
    Sheet(Result<Stamped<Sheet>, BackendError>),
}

impl Fetched {
    const fn source(&self) -> Source {
        match self {
            Self::Export(_) => Source::Export,
            Self::Sheet(_) => Source::Sheet,
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Cached(Cached),
    Fetched(Fetched),
    Panicked(Source),
}

#[derive(Debug)]
pub enum RivensIntent {
    /// Applies a query synchronously; always `Done`.
    SetQuery(RivensQuery),
    /// Refetches the export and the sheet whatever their age, joining any fetch already running.
    RefreshData,
}

/// A graded riven the account owns.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnedRiven {
    /// Stable across rereads of an unchanged inventory; not an inventory id.
    pub key: RivenKey,
    pub riven: Graded,
}

impl OwnedRiven {
    /// The weapon's name, or the last segment of its path when the export does not know it.
    pub fn weapon_label(&self) -> String {
        let weapon = &self.riven.weapon;
        weapon.name.clone().unwrap_or_else(|| {
            weapon
                .unique_name
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
    }

    /// The sheet's rating, when it could judge the riven.
    pub fn rating(&self) -> Option<Rating> {
        self.riven
            .assessment
            .verdict()
            .map(|verdict| verdict.rating)
    }
}

/// A riven whose challenge is still running.
#[derive(Clone, Debug, PartialEq)]
pub struct RevealedRiven {
    pub key: RivenKey,
    pub riven: Revealed,
}

/// A riven that could not be read; the others are unaffected.
#[derive(Clone, Debug, PartialEq)]
pub struct UnreadableRiven {
    pub key: RivenKey,
    pub class: Option<RivenClass>,
    pub error: ParseError,
}

/// Veiled rivens held as a stack. `class` is `None` for companion weapons, which unveil into
/// whichever pool the chosen weapon needs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VeiledCount {
    pub class: Option<RivenClass>,
    pub count: u32,
}

/// One data source as the page shows it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DataStatus {
    /// Unix seconds of the held copy's fetch; `None` when nothing is held.
    pub fetched_unix: Option<u64>,
    /// A cache read or a fetch is running.
    pub loading: bool,
    pub attempt_unix: Option<u64>,
    pub refreshing: bool,
    pub refreshed: bool,
    pub export_modified_unix: [Option<u64>; 2],
    /// The last failed fetch's text, cleared by a success. The held copy (if any) stays in use.
    pub error: Option<String>,
    /// Weapons known (export) or rows read (sheet).
    pub entries: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RivensSlice {
    pub query: RivensQuery,
    /// The owned rivens the query keeps, in its order.
    pub rows: Arc<[OwnedRiven]>,
    /// Every readable unveiled riven, whatever the filters say.
    pub total: usize,
    pub matching: usize,
    pub revealed: Arc<[RevealedRiven]>,
    pub veiled: Arc<[VeiledCount]>,
    pub unreadable: Arc<[UnreadableRiven]>,
    /// Every distinct weapon label among the owned rivens, sorted; for a filter's suggestions.
    pub weapons: Arc<[String]>,
    /// Whether a Full-mode read has produced rivens this run. False in every other mode and
    /// right after a downgrade.
    pub inventory: bool,
    /// Whether both inventory sections were fully observed without clipping.
    pub inventory_complete: bool,
    /// When the displayed saved inventory was observed.
    pub inventory_saved_at: Option<u64>,
    pub export: DataStatus,
    pub sheet: DataStatus,
    /// Public community rows, available independently of inventory access.
    pub public_sheet: Option<Arc<Sheet>>,
}

/// A held data source.
#[derive(Debug)]
struct Held<T> {
    data: Option<Arc<T>>,
    fetched_unix: Option<u64>,
    export_modified_unix: [Option<u64>; 2],
    error: Option<String>,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self {
            data: None,
            fetched_unix: None,
            export_modified_unix: [None; 2],
            error: None,
        }
    }
}

impl<T> Held<T> {
    fn install(&mut self, stamped: Stamped<T>) {
        self.data = Some(stamped.data);
        self.fetched_unix = Some(stamped.fetched_unix);
        self.export_modified_unix = stamped.export_modified_unix;
        self.error = None;
    }

    fn stale(&self, now: u64) -> bool {
        self.fetched_unix
            .is_none_or(|fetched| now.saturating_sub(fetched) >= DATA_MAX_AGE)
    }
}

/// A `RefreshData` waiting for the sources it covers.
#[derive(Debug)]
struct Request {
    intent: IntentId,
    pending: BTreeSet<Source>,
    /// In the order of the sources, so the outcome does not depend on which worker finished first.
    failures: BTreeMap<Source, BackendError>,
}

/// What the grading was last computed from, and the result.
#[derive(Default)]
struct Derived {
    holdings: Option<Arc<RivenHoldings>>,
    saved: Option<Arc<SavedRivens>>,
    export: Option<Arc<RivenExport>>,
    sheet: Option<Arc<Sheet>>,
    owned: Vec<OwnedRiven>,
    revealed: Arc<[RevealedRiven]>,
    veiled: Arc<[VeiledCount]>,
    unreadable: Arc<[UnreadableRiven]>,
    weapons: Arc<[String]>,
    inventory_complete: bool,
}

#[derive(Default)]
pub(crate) struct RivensState {
    export: Held<RivenExport>,
    sheet: Held<Sheet>,
    /// Sources with a cache read or a fetch in flight: at most one each.
    running: BTreeSet<Source>,
    fetching: BTreeSet<Source>,
    attempts: BTreeMap<Source, u64>,
    refreshed: BTreeSet<Source>,
    requests: Vec<Request>,
    query: RivensQuery,
    derived: Derived,
    published: Option<RivensSlice>,
    /// The slice must be rebuilt: something other than the derived inputs changed.
    dirty: bool,
}

fn same<T>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl RivensState {
    /// The slice to publish at startup, recorded so the first change is compared against it.
    pub(crate) fn initial_slice(&mut self) -> Arc<RivensSlice> {
        let slice = self.build(false);
        self.published = Some(slice.clone());
        Arc::new(slice)
    }

    fn set_error(&mut self, source: Source, error: String) {
        match source {
            Source::Export => self.export.error = Some(error),
            Source::Sheet => self.sheet.error = Some(error),
        }
    }

    fn status<T>(&self, held: &Held<T>, source: Source, entries: usize) -> DataStatus {
        DataStatus {
            fetched_unix: held.fetched_unix,
            loading: self.running.contains(&source),
            attempt_unix: self.attempts.get(&source).copied(),
            refreshing: self.fetching.contains(&source),
            refreshed: self.refreshed.contains(&source),
            export_modified_unix: held.export_modified_unix,
            error: held.error.clone(),
            entries,
        }
    }

    fn build(&self, holdings_present: bool) -> RivensSlice {
        let derived = &self.derived;
        let rows = query::select(&derived.owned, &self.query);
        RivensSlice {
            query: self.query.clone(),
            matching: rows.len(),
            rows: rows.into(),
            total: derived.owned.len(),
            revealed: Arc::clone(&derived.revealed),
            veiled: Arc::clone(&derived.veiled),
            unreadable: Arc::clone(&derived.unreadable),
            weapons: Arc::clone(&derived.weapons),
            inventory: holdings_present,
            inventory_complete: holdings_present && derived.inventory_complete,
            inventory_saved_at: derived.saved.as_ref().map(|saved| saved.observed_at),
            export: self.status(
                &self.export,
                Source::Export,
                self.export.data.as_ref().map_or(0, |d| d.weapons.len()),
            ),
            sheet: self.status(
                &self.sheet,
                Source::Sheet,
                self.sheet.data.as_ref().map_or(0, |d| d.len()),
            ),
            public_sheet: self.sheet.data.clone(),
        }
    }
}

/// Grades every riven the inventory holds.
fn derive(
    holdings: Option<&Arc<RivenHoldings>>,
    export: Option<&Arc<RivenExport>>,
    sheet: Option<&Arc<Sheet>>,
) -> Derived {
    let context = Context {
        export: export.map(Arc::as_ref),
        sheet: sheet.map(Arc::as_ref),
    };
    let mut owned = Vec::new();
    let mut revealed = Vec::new();
    let mut unreadable = Vec::new();
    let mut veiled: BTreeMap<Option<RivenClass>, u32> = BTreeMap::new();
    let mut inventory_complete = holdings.is_some_and(|held| held.complete());
    if let Some(held) = holdings {
        let mut seen: HashMap<(&str, &str), u32> = HashMap::new();
        for row in held.rows() {
            let text = row.fingerprint().unwrap_or_default();
            let occurrence = seen.entry((row.item_type(), text)).or_default();
            let key = RivenKey::new(row.item_type(), text, *occurrence);
            *occurrence += 1;
            match riven::parse(row.item_type(), row.fingerprint()) {
                Ok(Riven::Unveiled(unveiled)) => owned.push(OwnedRiven {
                    key,
                    riven: riven::analyze(&unveiled, &context),
                }),
                Ok(Riven::Revealed(riven)) => revealed.push(RevealedRiven { key, riven }),
                Err(error) => unreadable.push(UnreadableRiven {
                    key,
                    class: RivenClass::from_item_type(row.item_type()),
                    error,
                }),
            }
        }
        for (item_type, count) in held.veiled() {
            if let Some(class) = riven::veiled_class(item_type) {
                let total = veiled.entry(class).or_default();
                if let Some(sum) = total.checked_add(*count) {
                    *total = sum;
                } else {
                    *total = u32::MAX;
                    inventory_complete = false;
                }
            } else {
                inventory_complete = false;
            }
        }
    }
    let weapons: BTreeSet<String> = owned.iter().map(OwnedRiven::weapon_label).collect();
    Derived {
        holdings: holdings.cloned(),
        saved: None,
        inventory_complete,
        export: export.cloned(),
        sheet: sheet.cloned(),
        owned,
        revealed: revealed.into(),
        veiled: veiled
            .into_iter()
            .map(|(class, count)| VeiledCount { class, count })
            .collect(),
        unreadable: unreadable.into(),
        weapons: weapons.into_iter().collect(),
    }
}

fn derive_saved(
    held: &Arc<SavedRivens>,
    export: Option<&Arc<RivenExport>>,
    sheet: Option<&Arc<Sheet>>,
) -> Derived {
    let context = Context {
        export: export.map(Arc::as_ref),
        sheet: sheet.map(Arc::as_ref),
    };
    let mut owned = Vec::new();
    let mut revealed = Vec::new();
    let mut unreadable = Vec::new();
    for row in &held.rows {
        match &row.parsed {
            Ok(Riven::Unveiled(riven)) => owned.push(OwnedRiven {
                key: row.key,
                riven: riven::analyze(riven, &context),
            }),
            Ok(Riven::Revealed(riven)) => revealed.push(RevealedRiven {
                key: row.key,
                riven: riven.clone(),
            }),
            Err(error) => unreadable.push(UnreadableRiven {
                key: row.key,
                class: row.class,
                error: *error,
            }),
        }
    }
    let mut veiled = BTreeMap::<Option<RivenClass>, u32>::new();
    let mut inventory_complete = held.complete;
    for (item_type, count) in &held.veiled {
        if let Some(class) = riven::veiled_class(item_type) {
            let total = veiled.entry(class).or_default();
            if let Some(sum) = total.checked_add(*count) {
                *total = sum;
            } else {
                *total = u32::MAX;
                inventory_complete = false;
            }
        } else {
            inventory_complete = false;
        }
    }
    let weapons: BTreeSet<String> = owned.iter().map(OwnedRiven::weapon_label).collect();
    Derived {
        holdings: None,
        saved: Some(Arc::clone(held)),
        export: export.cloned(),
        sheet: sheet.cloned(),
        owned,
        revealed: revealed.into(),
        veiled: veiled
            .into_iter()
            .map(|(class, count)| VeiledCount { class, count })
            .collect(),
        unreadable: unreadable.into(),
        weapons: weapons.into_iter().collect(),
        inventory_complete,
    }
}

/// Brings the slice up to date after a command. `holdings` are the rivens the collection holds
/// (`None` outside Full mode and after a downgrade).
pub(crate) fn on_derived(
    state: &mut RivensState,
    holdings: Option<&Arc<RivenHoldings>>,
    saved: Option<&Arc<SavedRivens>>,
    pending: &mut Vec<SliceUpdate>,
) {
    let export = state.export.data.clone();
    let sheet = state.sheet.data.clone();
    let derived = &state.derived;
    let inputs_changed = !same(derived.holdings.as_ref(), holdings)
        || !same(derived.saved.as_ref(), saved)
        || !same(derived.export.as_ref(), export.as_ref())
        || !same(derived.sheet.as_ref(), sheet.as_ref());
    if inputs_changed {
        state.derived = saved.map_or_else(
            || derive(holdings, export.as_ref(), sheet.as_ref()),
            |saved| derive_saved(saved, export.as_ref(), sheet.as_ref()),
        );
    } else if !state.dirty && state.published.is_some() {
        return;
    }
    state.dirty = false;
    let next = state.build(holdings.is_some() || saved.is_some());
    if state.published.as_ref() != Some(&next) {
        state.published = Some(next.clone());
        pending.push(SliceUpdate::Rivens(Arc::new(next)));
    }
}
