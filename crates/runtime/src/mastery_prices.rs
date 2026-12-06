//! Public, short-lived prices for the currently displayed mastery recipe.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use warframe_acquisition::CatalogIndex;
pub use warframe_market::OnlineStatus;
use warframe_market::{LiveQuote, MarketError, MarketItems, OrderBook, public_order_book};

use crate::core::{self, Ctx};
use crate::market::{MarketBackend, MarketState};
use crate::worker::{CancelToken, Capability};

const TTL: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(30);
pub const MAX_VISIBLE: usize = 64;
const MAX_CACHE: usize = 256;
const BATCH: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum QuoteKind {
    Part,
    Set,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct QuoteKey {
    pub path: String,
    pub kind: QuoteKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuoteStatus {
    Loading,
    Available,
    NoSellers,
    Unavailable,
    Stale,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PartQuote {
    pub key: QuoteKey,
    pub status: QuoteStatus,
    pub quote: Option<LiveQuote>,
    /// Unix seconds when the last successful response was received.
    pub fetched_at: Option<u64>,
}

#[derive(Clone)]
struct Cached {
    quote: PartQuote,
    attempted: Instant,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct BookKey {
    pub item_id: String,
    pub rank: Option<u32>,
    pub subtype: Option<String>,
    pub per_trade: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicBook {
    pub key: BookKey,
    pub status: QuoteStatus,
    pub book: Option<Arc<OrderBook>>,
    pub fetched_at: Option<u64>,
}

type Identity = BookKey;

#[derive(Clone, Debug)]
struct Response {
    result: Result<Arc<OrderBook>, MarketError>,
    fetched_at: Option<u64>,
    attempted: Instant,
}

impl Response {
    fn new(result: Result<Arc<OrderBook>, MarketError>) -> Self {
        Self {
            fetched_at: result.is_ok().then(platform::unix_now).flatten(),
            result,
            attempted: Instant::now(),
        }
    }
    fn fresh(&self) -> bool {
        self.attempted.elapsed() < if self.result.is_ok() { TTL } else { RETRY }
    }
}

#[derive(Default)]
pub(crate) struct State {
    visible: Vec<QuoteKey>,
    visible_books: Vec<BookKey>,
    books: BTreeMap<BookKey, (PublicBook, Instant)>,
    forced_books: BTreeSet<BookKey>,
    cache: BTreeMap<QuoteKey, Cached>,
    identity_cache: Arc<Mutex<BTreeMap<Identity, Response>>>,
    revision: u64,
    running: bool,
    cancel: Option<CancelToken>,
    catalog: Option<Arc<CatalogIndex>>,
    market_items: Option<Arc<MarketItems>>,
}

#[derive(Debug)]
pub struct Event {
    revision: u64,
    items: Option<Arc<MarketItems>>,
    results: Vec<(QuoteKey, Response)>,
    books: Vec<(BookKey, Response)>,
}

impl State {
    pub(crate) fn retired(&mut self) {
        self.running = false;
        self.cancel = None;
        self.revision = self.revision.wrapping_add(1);
    }
    fn invalidate(&mut self) {
        self.cache.clear();
        // A cancelled worker may already have passed its cancellation check. Give the new
        // generation a different cache so that worker cannot repopulate it afterward.
        self.identity_cache = Arc::default();
        // Explicit book keys do not depend on either catalogue. Let an in-flight
        // book-only request finish when these tables change.
        if !self.visible.is_empty() {
            self.revision = self.revision.wrapping_add(1);
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
    }
    pub(crate) fn set_catalog(&mut self, catalog: Option<&Arc<CatalogIndex>>) -> bool {
        if !crate::slices::same_arc(self.catalog.as_ref(), catalog) {
            self.catalog = catalog.cloned();
            self.invalidate();
            true
        } else {
            false
        }
    }
    fn set_items(&mut self, items: Option<Arc<MarketItems>>) -> bool {
        if !crate::slices::same_arc(self.market_items.as_ref(), items.as_ref()) {
            self.market_items = items;
            self.invalidate();
            true
        } else {
            false
        }
    }

    pub(crate) fn set_visible(&mut self, keys: Vec<QuoteKey>) {
        let mut seen = BTreeSet::new();
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|key| {
                key.path.starts_with("/Lotus/") && key.path.len() <= 512 && seen.insert(key.clone())
            })
            .take(MAX_VISIBLE)
            .collect();
        if self.visible != keys {
            self.visible = keys;
            self.revision = self.revision.wrapping_add(1);
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
    }

    pub(crate) fn set_books(&mut self, keys: Vec<BookKey>) {
        let mut seen = BTreeSet::new();
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|key| {
                !key.item_id.is_empty()
                    && key.item_id.len() <= 128
                    && key
                        .item_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    && seen.insert(key.clone())
            })
            .take(MAX_VISIBLE)
            .collect();
        if self.visible_books != keys {
            self.visible_books = keys;
            self.forced_books
                .retain(|key| self.visible_books.contains(key));
            self.revision = self.revision.wrapping_add(1);
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
    }
    pub(crate) fn refresh_book(&mut self, key: &BookKey) {
        if !self.visible_books.contains(key) {
            return;
        }
        self.forced_books.insert(key.clone());
        // Isolate the new generation from a cancelled worker that may still write its cache.
        self.identity_cache = Arc::default();
        self.revision = self.revision.wrapping_add(1);
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
    pub(crate) fn books(&self) -> Arc<[PublicBook]> {
        self.visible_books
            .iter()
            .map(|key| match self.books.get(key) {
                Some((row, attempted)) => {
                    let mut row = row.clone();
                    if self.forced_books.contains(key) {
                        row.status = QuoteStatus::Loading;
                    } else if attempted.elapsed() >= TTL
                        && matches!(row.status, QuoteStatus::Available | QuoteStatus::NoSellers)
                    {
                        row.status = QuoteStatus::Stale;
                    }
                    row
                }
                None => PublicBook {
                    key: key.clone(),
                    status: QuoteStatus::Loading,
                    book: None,
                    fetched_at: None,
                },
            })
            .collect::<Vec<_>>()
            .into()
    }

    pub(crate) fn rows(&self) -> Arc<[PartQuote]> {
        let now = Instant::now();
        self.visible
            .iter()
            .map(|key| match self.cache.get(key) {
                Some(cached) => {
                    let mut quote = cached.quote.clone();
                    if now.duration_since(cached.attempted) >= TTL
                        && quote.status == QuoteStatus::Available
                    {
                        quote.status = QuoteStatus::Stale;
                    }
                    quote
                }
                None => PartQuote {
                    key: key.clone(),
                    status: QuoteStatus::Loading,
                    quote: None,
                    fetched_at: None,
                },
            })
            .collect::<Vec<_>>()
            .into()
    }

    pub(crate) fn on_event(&mut self, event: Event) {
        self.running = false;
        self.cancel = None;
        if event.revision != self.revision {
            return;
        }
        if let Some(items) = event.items {
            self.market_items = Some(items);
        }
        let now = Instant::now();
        for (key, response) in event.books {
            self.forced_books.remove(&key);
            let old = self.books.get(&key).map(|(row, _)| row.clone());
            let (status, book, fetched_at) = match response.result {
                Ok(book) => (
                    if book.sells.is_empty() && book.buys.is_empty() {
                        QuoteStatus::NoSellers
                    } else {
                        QuoteStatus::Available
                    },
                    Some(book),
                    response.fetched_at,
                ),
                Err(_) => match old {
                    Some(old) if old.book.is_some() => {
                        (QuoteStatus::Stale, old.book, old.fetched_at)
                    }
                    _ => (QuoteStatus::Unavailable, None, None),
                },
            };
            self.books.insert(
                key.clone(),
                (
                    PublicBook {
                        key,
                        status,
                        book,
                        fetched_at,
                    },
                    response.attempted.min(now),
                ),
            );
        }
        while self.books.len() > MAX_CACHE {
            let victim = self
                .books
                .iter()
                .filter(|(key, _)| !self.visible_books.contains(key))
                .min_by_key(|(_, (_, attempted))| *attempted)
                .map(|(key, _)| key.clone());
            if let Some(victim) = victim {
                self.books.remove(&victim);
            } else {
                break;
            }
        }
        for (key, response) in event.results {
            let old = self.cache.get(&key).map(|c| c.quote.clone());
            let (status, quote, fetched_at) = match response.result {
                Ok(book) => match book.sells.first() {
                    Some(row) => (QuoteStatus::Available, Some(row.quote), response.fetched_at),
                    None => (QuoteStatus::NoSellers, None, response.fetched_at),
                },
                Err(_) => match old {
                    Some(old) if old.quote.is_some() => {
                        (QuoteStatus::Stale, old.quote, old.fetched_at)
                    }
                    _ => (QuoteStatus::Unavailable, None, None),
                },
            };
            self.cache.insert(
                key.clone(),
                Cached {
                    quote: PartQuote {
                        key,
                        status,
                        quote,
                        fetched_at,
                    },
                    attempted: response.attempted.min(now),
                },
            );
        }
        while self.cache.len() > MAX_CACHE {
            let victim = self
                .cache
                .iter()
                .filter(|(key, _)| !self.visible.contains(key))
                .min_by_key(|(_, c)| c.attempted)
                .map(|(k, _)| k.clone());
            if let Some(victim) = victim {
                self.cache.remove(&victim);
            } else {
                break;
            }
        }
    }

    fn pending_keys(&self) -> Vec<QuoteKey> {
        let now = Instant::now();
        self.visible
            .iter()
            .filter(|key| {
                self.cache.get(*key).is_none_or(|cached| {
                    now.duration_since(cached.attempted)
                        >= if matches!(
                            cached.quote.status,
                            QuoteStatus::Unavailable | QuoteStatus::Stale
                        ) {
                            RETRY
                        } else {
                            TTL
                        }
                })
            })
            .take(BATCH)
            .cloned()
            .collect()
    }

    fn pending_book_keys(&self) -> Vec<BookKey> {
        self.visible_books
            .iter()
            .filter(|key| {
                self.forced_books.contains(*key)
                    || self.books.get(*key).is_none_or(|(row, attempted)| {
                        attempted.elapsed()
                            >= if matches!(
                                row.status,
                                QuoteStatus::Unavailable | QuoteStatus::Stale
                            ) {
                                RETRY
                            } else {
                                TTL
                            }
                    })
            })
            .take(BATCH)
            .cloned()
            .collect()
    }

    pub(crate) fn start(
        &mut self,
        market: &MarketState,
        backend: &Arc<dyn MarketBackend>,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        // The first quote worker loads the shared catalogue itself and returns it with its quotes.
        // Observing that first load here would cancel the worker that just populated it.
        if self.running && self.market_items.is_none() {
            return false;
        }
        let changed = self.set_items(market.cached_public_items());
        if self.running {
            return changed;
        }
        let keys = self.pending_keys();
        let book_keys = self.pending_book_keys();
        if keys.is_empty() && book_keys.is_empty() {
            return changed;
        }
        let revision = self.revision;
        let work = market.work(backend);
        let local_cancel = CancelToken::new();
        let worker_cancel = local_cancel.clone();
        let catalog = self.catalog.clone();
        let identity_cache = Arc::clone(&self.identity_cache);
        let panic_keys = keys.clone();
        let denied_keys = keys.clone();
        let panic_books = book_keys.clone();
        let denied_books = book_keys.clone();
        let failure = unavailable_event(revision, panic_keys, panic_books);
        let started = ctx.spawn(
            "mastery-public-prices",
            Capability::Network,
            None,
            core::Event::Selling(crate::selling::Event::MasteryPrices(failure)),
            move |cancel| {
                let work = work
                    .with_cancel(cancel)
                    .with_secondary_cancel(&worker_cancel);
                let items = (!keys.is_empty()).then(|| work.items());
                let mut results = Vec::new();
                let mut books = Vec::new();
                let fetch = |key: &BookKey| {
                    if let Some(cached) = platform::lock(&identity_cache)
                        .get(key)
                        .filter(|value| value.fresh())
                        .cloned()
                    {
                        return cached;
                    }
                    let listing = warframe_market::Listing {
                        item_id: &key.item_id,
                        rank: key.rank,
                        subtype: key.subtype.as_deref(),
                        per_trade: key.per_trade,
                    };
                    let value = Response::new(
                        public_order_book(&work.unbound_transport(), &listing).map(Arc::new),
                    );
                    if !cancel.is_cancelled() && !worker_cancel.is_cancelled() {
                        let mut cache = platform::lock(&identity_cache);
                        cache.insert(key.clone(), value.clone());
                        if cache.len() > MAX_CACHE
                            && let Some(victim) = cache
                                .iter()
                                .min_by_key(|(_, value)| value.attempted)
                                .map(|(key, _)| key.clone())
                        {
                            cache.remove(&victim);
                        }
                    }
                    value
                };
                for key in book_keys {
                    if cancel.is_cancelled() || worker_cancel.is_cancelled() {
                        break;
                    }
                    let response = fetch(&key);
                    books.push((key, response));
                }
                for key in keys {
                    if cancel.is_cancelled() || worker_cancel.is_cancelled() {
                        break;
                    }
                    let response = match items.as_ref().expect("mastery keys require items") {
                        Ok(items) => match resolve(items, catalog.as_deref(), &key) {
                            Some(listing) => fetch(&BookKey {
                                item_id: listing.item_id.to_owned(),
                                rank: listing.rank,
                                subtype: listing.subtype.map(str::to_owned),
                                per_trade: listing.per_trade,
                            }),
                            None => Response::new(Err(MarketError::Rejected)),
                        },
                        Err(error) => Response::new(Err(*error)),
                    };
                    results.push((key, response));
                }
                core::Event::Selling(crate::selling::Event::MasteryPrices(Event {
                    revision,
                    items: items.and_then(Result::ok),
                    results,
                    books,
                }))
            },
        );
        if started.is_ok() {
            self.running = true;
            self.cancel = Some(local_cancel);
            changed
        } else {
            self.on_event(unavailable_event(revision, denied_keys, denied_books));
            true
        }
    }
}

fn unavailable_event(revision: u64, keys: Vec<QuoteKey>, books: Vec<BookKey>) -> Event {
    Event {
        revision,
        items: None,
        books: books
            .into_iter()
            .map(|key| (key, Response::new(Err(MarketError::Unreachable))))
            .collect(),
        results: keys
            .into_iter()
            .map(|key| (key, Response::new(Err(MarketError::Unreachable))))
            .collect(),
    }
}

fn resolve<'a>(
    items: &'a MarketItems,
    catalog: Option<&CatalogIndex>,
    key: &QuoteKey,
) -> Option<warframe_market::Listing<'a>> {
    let listing = match key.kind {
        QuoteKind::Set => items.set_listing(&key.path),
        QuoteKind::Part => items.holding_listing(&key.path, None).or_else(|| {
            if items.contains_path(&key.path) {
                return None;
            }
            let catalog = catalog?;
            let (recipe, slot) = catalog.part_parent(&key.path)?;
            if !slot.tradable {
                return None;
            }
            let alternate = key
                .path
                .strip_suffix("Blueprint")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}Blueprint", key.path));
            let (other_recipe, other_slot) = catalog.part_parent(&alternate)?;
            if recipe.parent != other_recipe.parent || slot.path != other_slot.path {
                return None;
            }
            items.holding_listing(&alternate, None)
        }),
    }?;
    items.quote_identity_is_unique(&listing).then_some(listing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str, kind: QuoteKind) -> QuoteKey {
        QuoteKey {
            path: path.into(),
            kind,
        }
    }
    fn response(
        result: Result<Option<LiveQuote>, MarketError>,
        fetched_at: Option<u64>,
    ) -> Response {
        Response {
            result: result.map(|quote| {
                Arc::new(OrderBook {
                    sells: quote
                        .into_iter()
                        .map(|quote| warframe_market::BookOrder {
                            id: None,
                            quote,
                            status: warframe_market::OnlineStatus::Online,
                            trader: None,
                        })
                        .collect(),
                    buys: vec![],
                })
            }),
            fetched_at,
            attempted: Instant::now(),
        }
    }

    #[test]
    fn parts_and_sets_have_distinct_exact_public_identities() {
        let items = MarketItems::from_response(br#"{"data":[
          {"id":"built","gameRef":"/Lotus/Example","i18n":{"en":{"name":"Example"}}},
          {"id":"set","gameRef":"/Lotus/Example","tags":["set"],"i18n":{"en":{"name":"Example Set"}}},
          {"id":"part","gameRef":"/Lotus/ExamplePart","i18n":{"en":{"name":"Example Part"}}},
          {"id":"duplicated1","gameRef":"/Lotus/A","i18n":{"en":{"name":"Ambiguous"}}},
          {"id":"duplicated2","gameRef":"/Lotus/B","i18n":{"en":{"name":"Ambiguous"}}},
          {"id":"charges","gameRef":"/Lotus/C","maxCharges":3,"i18n":{"en":{"name":"Charges"}}}
        ]}"#).unwrap();
        assert_eq!(
            resolve(&items, None, &key("/Lotus/Example", QuoteKind::Part))
                .unwrap()
                .item_id,
            "built"
        );
        assert_eq!(
            resolve(&items, None, &key("/Lotus/Example", QuoteKind::Set))
                .unwrap()
                .item_id,
            "set"
        );
        assert_eq!(
            resolve(&items, None, &key("/Lotus/ExamplePart", QuoteKind::Part))
                .unwrap()
                .item_id,
            "part"
        );
        assert!(resolve(&items, None, &key("/Lotus/ExamplePart", QuoteKind::Set)).is_none());
        assert!(resolve(&items, None, &key("/Lotus/A", QuoteKind::Part)).is_none());
        assert!(resolve(&items, None, &key("/Lotus/C", QuoteKind::Part)).is_none());
        assert!(resolve(&items, None, &key("/Lotus/Unknown", QuoteKind::Part)).is_none());
    }

    #[test]
    fn stale_cancelled_and_retry_results_preserve_only_successful_ages() {
        let item = key("/Lotus/Part", QuoteKind::Part);
        let mut state = State::default();
        state.set_visible(vec![item.clone(), item.clone()]);
        assert_eq!(state.rows().len(), 1);
        let quote = LiveQuote {
            platinum: 7,
            per_trade: 3,
            stock: 6,
        };
        state.on_event(Event {
            revision: state.revision,
            items: None,
            books: vec![],
            results: vec![(item.clone(), response(Ok(Some(quote)), Some(100)))],
        });
        assert_eq!(state.rows()[0].fetched_at, Some(100));
        state.on_event(Event {
            revision: state.revision,
            items: None,
            books: vec![],
            results: vec![(item.clone(), response(Err(MarketError::Unreachable), None))],
        });
        assert_eq!(state.rows()[0].status, QuoteStatus::Stale);
        assert_eq!(state.rows()[0].fetched_at, Some(100));
        assert_eq!(state.rows()[0].quote, Some(quote));
        let old_revision = state.revision;
        state.set_visible(vec![]);
        state.on_event(Event {
            revision: old_revision,
            items: None,
            books: vec![],
            results: vec![(item.clone(), response(Ok(None), Some(101)))],
        });
        state.set_visible(vec![item.clone()]);
        assert_eq!(state.rows()[0].fetched_at, Some(100));
        state.on_event(Event {
            revision: state.revision,
            items: None,
            books: vec![],
            results: vec![(item, response(Ok(None), Some(102)))],
        });
        assert_eq!(state.rows()[0].status, QuoteStatus::NoSellers);
        assert_eq!(state.rows()[0].fetched_at, Some(102));
        assert_eq!(state.rows()[0].quote, None);
    }

    #[test]
    fn a_changed_catalogue_or_market_table_invalidates_existing_quotes() {
        let item = key("/Lotus/Part", QuoteKind::Part);
        let mut state = State::default();
        state.set_visible(vec![item.clone()]);
        let table = Arc::new(MarketItems::from_response(br#"{"data":[]}"#).unwrap());
        assert!(state.set_items(Some(table.clone())));
        state.on_event(Event {
            revision: state.revision,
            items: Some(table.clone()),
            books: vec![],
            results: vec![(item.clone(), response(Ok(None), Some(100)))],
        });
        assert!(!state.set_items(Some(table)));
        assert_eq!(state.rows()[0].status, QuoteStatus::NoSellers);
        let replacement = Arc::new(MarketItems::from_response(br#"{"data":[]}"#).unwrap());
        assert!(state.set_items(Some(replacement)));
        assert_eq!(state.rows()[0].status, QuoteStatus::Loading);
        state.on_event(Event {
            revision: state.revision,
            items: None,
            books: vec![],
            results: vec![(item, response(Ok(None), Some(101)))],
        });
        let catalog = Arc::new(CatalogIndex::default());
        assert!(state.set_catalog(Some(&catalog)));
        assert_eq!(state.rows()[0].status, QuoteStatus::Loading);
        assert!(!state.set_catalog(Some(&catalog)));
    }

    #[test]
    fn catalogue_changes_preserve_book_only_results_and_inflight_generation() {
        let key = BookKey {
            item_id: "item".into(),
            rank: None,
            subtype: None,
            per_trade: None,
        };
        let mut state = State::default();
        state.set_books(vec![key.clone()]);
        let revision = state.revision;
        let table = Arc::new(MarketItems::from_response(br#"{"data":[]}"#).unwrap());
        assert!(state.set_items(Some(table)));
        assert!(state.set_catalog(Some(&Arc::new(CatalogIndex::default()))));
        assert_eq!(state.revision, revision);
        state.on_event(Event {
            revision,
            items: None,
            results: vec![],
            books: vec![(key, Response::new(Ok(Arc::new(OrderBook::default()))))],
        });
        assert_eq!(state.books()[0].status, QuoteStatus::NoSellers);
        assert!(state.set_items(None));
        assert_eq!(state.books()[0].status, QuoteStatus::NoSellers);
    }

    #[test]
    fn book_refresh_retains_old_results_on_failure_and_rejects_cancelled_generation() {
        let key = BookKey {
            item_id: "item".into(),
            rank: None,
            subtype: None,
            per_trade: None,
        };
        let mut state = State::default();
        state.set_books(vec![key.clone(), key.clone()]);
        let book = Arc::new(OrderBook::default());
        state.on_event(Event {
            revision: state.revision,
            items: None,
            results: vec![],
            books: vec![(
                key.clone(),
                Response {
                    result: Ok(book.clone()),
                    fetched_at: Some(100),
                    attempted: Instant::now(),
                },
            )],
        });
        assert_eq!(state.books()[0].status, QuoteStatus::NoSellers);
        let old_revision = state.revision;
        state.refresh_book(&key);
        state.on_event(Event {
            revision: old_revision,
            items: None,
            results: vec![],
            books: vec![(key.clone(), Response::new(Err(MarketError::Rejected)))],
        });
        assert_eq!(state.books()[0].status, QuoteStatus::Loading);
        state.on_event(Event {
            revision: state.revision,
            items: None,
            results: vec![],
            books: vec![(key, Response::new(Err(MarketError::Unreachable)))],
        });
        assert_eq!(state.books()[0].status, QuoteStatus::Stale);
        assert_eq!(state.books()[0].book, Some(book));
        assert_eq!(state.books()[0].fetched_at, Some(100));
    }

    #[test]
    fn retired_worker_cannot_repopulate_a_new_identity_cache() {
        let mut state = State::default();
        let old_cache = Arc::clone(&state.identity_cache);
        state.invalidate();
        platform::lock(&old_cache).insert(
            BookKey {
                item_id: "old-id".into(),
                rank: None,
                subtype: None,
                per_trade: None,
            },
            response(Ok(None), Some(1)),
        );
        assert!(platform::lock(&state.identity_cache).is_empty());
    }
}
