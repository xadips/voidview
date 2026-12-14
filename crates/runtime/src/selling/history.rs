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
use warframe_market::{History, MarketError, public_history};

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
}
#[derive(Debug)]
pub struct Event {
    revision: u64,
    key: BookKey,
    result: Result<History, MarketError>,
}
impl State {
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
        if self.running {
            return false;
        }
        let Some(key) = self.selected.clone() else {
            return false;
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
            return false;
        }
        let revision = self.revision;
        let work = market.work(backend);
        let local = CancelToken::new();
        let worker_cancel = local.clone();
        let failure = Event {
            revision,
            key: key.clone(),
            result: Err(MarketError::Unreachable),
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
                let result = work.items().and_then(|items| {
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
        });
        assert_eq!(state.view().unwrap().status, QuoteStatus::Available);
        state.refresh(&second);
        state.event(Event {
            revision: state.revision,
            key: second,
            result: Err(MarketError::Unreachable),
        });
        let view = state.view().unwrap();
        assert_eq!(view.status, QuoteStatus::Stale);
        assert_eq!(view.hours.len(), 1);
    }
}
