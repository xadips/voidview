//! Public historical statistics for the selected market item.
use crate::{
    core::{self, Ctx},
    market::{MarketBackend, MarketState},
    mastery_prices::{BookKey, QuoteStatus},
    worker::{CancelToken, Capability},
};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
pub use warframe_market::HistoryPoint;
use warframe_market::{History, MarketError, MarketItems, public_history};

#[derive(Clone, Debug, PartialEq)]
pub struct MarketHistory {
    pub key: BookKey,
    pub status: QuoteStatus,
    pub fetched_at: Option<u64>,
    pub hours: Arc<[HistoryPoint]>,
    pub days: Arc<[HistoryPoint]>,
}
#[derive(Default)]
pub(super) struct State {
    selected: Option<BookKey>,
    cache: BTreeMap<BookKey, (MarketHistory, Instant)>,
    revision: u64,
    running: bool,
    cancel: Option<CancelToken>,
    force: bool,
    items: Option<Arc<MarketItems>>,
}
#[derive(Debug)]
pub struct Event {
    revision: u64,
    key: BookKey,
    result: Result<History, MarketError>,
    items: Option<Arc<MarketItems>>,
}
impl State {
    fn set_items(&mut self, items: Option<Arc<MarketItems>>) -> bool {
        if crate::slices::same_arc(self.items.as_ref(), items.as_ref()) {
            return false;
        }
        let invalidate = self.items.is_some() || !self.cache.is_empty();
        self.items = items;
        if invalidate {
            self.cache.clear();
            self.revision = self.revision.wrapping_add(1);
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
        invalidate
    }
    pub(super) fn select(&mut self, key: Option<BookKey>) {
        if self.selected != key {
            self.selected = key;
            self.revision = self.revision.wrapping_add(1);
            self.force = false;
            if let Some(c) = &self.cancel {
                c.cancel();
            }
        }
    }
    pub(super) fn refresh(&mut self, key: &BookKey) {
        if self.selected.as_ref() == Some(key) {
            self.revision = self.revision.wrapping_add(1);
            self.force = true;
            if let Some(c) = &self.cancel {
                c.cancel();
            }
        }
    }
    pub(super) fn view(&self) -> Option<Arc<MarketHistory>> {
        let key = self.selected.as_ref()?;
        let mut row = self
            .cache
            .get(key)
            .map(|(r, _)| r.clone())
            .unwrap_or_else(|| MarketHistory {
                key: key.clone(),
                status: QuoteStatus::Loading,
                fetched_at: None,
                hours: Arc::default(),
                days: Arc::default(),
            });
        if self.force {
            row.status = QuoteStatus::Loading;
        }
        Some(Arc::new(row))
    }
    pub(super) fn retired(&mut self) {
        self.running = false;
        self.cancel = None;
        self.revision = self.revision.wrapping_add(1);
    }
    pub(super) fn event(&mut self, event: Event) {
        self.running = false;
        self.cancel = None;
        if event.revision != self.revision || self.selected.as_ref() != Some(&event.key) {
            return;
        }
        if let Some(items) = event.items {
            self.items = Some(items);
        }
        self.force = false;
        let old = self.cache.get(&event.key).map(|(r, _)| r.clone());
        let row = match event.result {
            Ok(data) => MarketHistory {
                key: event.key.clone(),
                status: if data.hours.is_empty() && data.days.is_empty() {
                    QuoteStatus::NoSellers
                } else {
                    QuoteStatus::Available
                },
                fetched_at: platform::unix_now(),
                hours: data.hours.into(),
                days: data.days.into(),
            },
            Err(_) => match old {
                Some(mut row) if row.fetched_at.is_some() => {
                    row.status = QuoteStatus::Stale;
                    row
                }
                _ => MarketHistory {
                    key: event.key.clone(),
                    status: QuoteStatus::Unavailable,
                    fetched_at: None,
                    hours: Arc::default(),
                    days: Arc::default(),
                },
            },
        };
        self.cache.insert(event.key, (row, Instant::now()));
        if self.cache.len() > 64
            && let Some(victim) = self
                .cache
                .iter()
                .filter(|(k, _)| self.selected.as_ref() != Some(*k))
                .min_by_key(|(_, (_, at))| *at)
                .map(|(k, _)| k.clone())
        {
            self.cache.remove(&victim);
        }
    }
    pub(super) fn start(
        &mut self,
        market: &MarketState,
        backend: &Arc<dyn MarketBackend>,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        // The first worker may load the shared table itself. Observe its result before comparing
        // table identity, so its own initial load does not cancel and duplicate the request.
        if self.running && self.items.is_none() {
            return false;
        }
        let changed = self.set_items(market.cached_public_items());
        if self.running {
            return changed;
        }
        let Some(key) = self.selected.clone() else {
            return changed;
        };
        if !self.force
            && self.cache.get(&key).is_some_and(|(r, at)| {
                at.elapsed()
                    < if matches!(r.status, QuoteStatus::Stale | QuoteStatus::Unavailable) {
                        Duration::from_secs(30)
                    } else {
                        Duration::from_secs(300)
                    }
            })
        {
            return changed;
        }
        let revision = self.revision;
        let work = market.work(backend);
        let local = CancelToken::new();
        let worker_cancel = local.clone();
        let failure = Event {
            revision,
            key: key.clone(),
            result: Err(MarketError::Unreachable),
            items: None,
        };
        let denied_key = key.clone();
        let started = ctx.spawn(
            "market-history",
            Capability::Network,
            None,
            core::Event::Selling(super::Event::History(failure)),
            move |cancel| {
                let work = work
                    .with_cancel(cancel)
                    .with_secondary_cancel(&worker_cancel);
                let items = work.items();
                let result = items.as_ref().map_err(|error| *error).and_then(|items| {
                    items
                        .public_slug(&key.item_id)
                        .ok_or(MarketError::Rejected)
                        .and_then(|slug| {
                            public_history(
                                &work.unbound_transport(),
                                slug,
                                key.rank,
                                key.subtype.as_deref(),
                            )
                        })
                });
                core::Event::Selling(super::Event::History(Event {
                    revision,
                    key,
                    result,
                    items: items.ok(),
                }))
            },
        );
        if started.is_ok() {
            self.running = true;
            self.cancel = Some(local);
        } else {
            self.event(Event {
                revision,
                key: denied_key,
                result: Err(MarketError::Unreachable),
                items: None,
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(id: &str) -> BookKey {
        BookKey {
            item_id: id.into(),
            rank: None,
            subtype: None,
            per_trade: None,
        }
    }
    #[test]
    fn selection_fences_old_responses_and_errors_keep_cached_data() {
        let mut state = State::default();
        let first = key("first");
        let second = key("second");
        state.select(Some(first.clone()));
        let old_revision = state.revision;
        state.select(Some(second.clone()));
        state.event(Event {
            revision: old_revision,
            key: first,
            result: Ok(History::default()),
            items: None,
        });
        assert_eq!(state.view().unwrap().key, second);
        assert_eq!(state.view().unwrap().status, QuoteStatus::Loading);
        state.event(Event {
            revision: state.revision,
            key: second.clone(),
            result: Ok(History {
                hours: vec![HistoryPoint {
                    time: 1,
                    median: 10.0,
                    moving_avg: None,
                    low: 8.0,
                    high: 12.0,
                    volume: 2,
                }],
                days: vec![],
            }),
            items: None,
        });
        assert_eq!(state.view().unwrap().status, QuoteStatus::Available);
        state.refresh(&second);
        state.event(Event {
            revision: state.revision,
            key: second,
            result: Err(MarketError::Unreachable),
            items: None,
        });
        let view = state.view().unwrap();
        assert_eq!(view.status, QuoteStatus::Stale);
        assert_eq!(view.hours.len(), 1);
    }
    #[test]
    fn replacing_catalogue_clears_cached_history_and_fences_old_result() {
        fn items(slug: &str) -> Arc<MarketItems> {
            Arc::new(MarketItems::from_response(format!(r#"{{"data":[{{"id":"first","slug":"{slug}","i18n":{{"en":{{"name":"First"}}}}}}]}}"#).as_bytes()).unwrap())
        }
        let first = items("first");
        let replacement = items("second");
        let mut state = State::default();
        assert!(!state.set_items(Some(first.clone())));
        state.select(Some(key("first")));
        state.event(Event {
            revision: state.revision,
            key: key("first"),
            result: Ok(History::default()),
            items: Some(first.clone()),
        });
        assert!(!state.set_items(Some(first)));
        assert_eq!(state.view().unwrap().status, QuoteStatus::NoSellers);
        let old = state.revision;
        let cancel = CancelToken::new();
        state.cancel = Some(cancel.clone());
        assert!(state.set_items(Some(replacement)));
        assert!(cancel.is_cancelled());
        state.event(Event {
            revision: old,
            key: key("first"),
            result: Ok(History::default()),
            items: None,
        });
        assert_eq!(state.view().unwrap().status, QuoteStatus::Loading);
        assert!(state.cache.is_empty());
    }
}
