//! Live quote projection. Updating the nested one-row models preserves card and control identity.
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use runtime::Slices;
use runtime::mastery_prices::{MAX_VISIBLE, PartQuote, QuoteKey, QuoteKind, QuoteStatus};
use runtime::selling::SellingIntent;
use slint::Model;

use super::State;
use crate::{MainWindow, MasteryHelperPrice};

const REFRESH: Duration = Duration::from_secs(30);

impl State {
    pub(in crate::shell) fn clear_mastery_quotes(&self) {
        self.mastery_helper.visible_cards.borrow_mut().clear();
        if !self.mastery_helper.quote_request.borrow().is_empty() {
            self.mastery_helper.quote_request.borrow_mut().clear();
            self.mastery_helper.quote_requested_at.set(None);
            self.runtime
                .dispatch(SellingIntent::SetMasteryQuotes(Vec::new()));
        }
    }

    pub(in crate::shell) fn sync_mastery_quotes(&self, ui: &MainWindow, slices: &Slices) {
        let cards = ui.get_mastery_helper_rows();
        let open_parts = self.mastery_helper.open_parts.borrow();
        let show_all = ui.get_mastery_helper_view() != 0;
        let visible = self.mastery_helper.visible_cards.borrow();
        let mut keys = Vec::new();
        let mut unique = BTreeSet::new();
        for priority in [true, false] {
            for card in cards.iter() {
                let is_visible = visible.contains(card.path.as_str());
                if is_visible != priority
                    || (show_all && !is_visible)
                    || (!show_all && !open_parts.contains(card.path.as_str()))
                {
                    continue;
                }
                let mut any = false;
                for part in card.parts.iter().filter(|part| part.quotable) {
                    any = true;
                    let key = QuoteKey {
                        path: part.path.to_string(),
                        kind: QuoteKind::Part,
                    };
                    if unique.insert(key.clone()) && keys.len() < MAX_VISIBLE {
                        keys.push(key);
                    }
                }
                if any {
                    let key = QuoteKey {
                        path: card.path.to_string(),
                        kind: QuoteKind::Set,
                    };
                    if unique.insert(key.clone()) && keys.len() < MAX_VISIBLE {
                        keys.push(key);
                    }
                }
            }
        }
        drop(visible);
        drop(open_parts);
        self.request_mastery_quotes(&keys);
        let selected: BTreeSet<_> = keys.into_iter().collect();
        let quotes: BTreeMap<_, _> = slices
            .selling
            .mastery_quotes
            .iter()
            .map(|quote| (&quote.key, quote))
            .collect();
        let now = platform::unix_now();
        for card in cards.iter() {
            let expanded = (show_all
                && self
                    .mastery_helper
                    .visible_cards
                    .borrow()
                    .contains(card.path.as_str()))
                || (!show_all
                    && self
                        .mastery_helper
                        .open_parts
                        .borrow()
                        .contains(card.path.as_str()));
            for part in card.parts.iter() {
                let key = QuoteKey {
                    path: part.path.to_string(),
                    kind: QuoteKind::Part,
                };
                if expanded && part.quotable && selected.contains(&key) {
                    update(
                        &part.quote,
                        present(&part.ingredient.name, &key, &selected, &quotes, now),
                    );
                }
            }
            let set = QuoteKey {
                path: card.path.to_string(),
                kind: QuoteKind::Set,
            };
            if expanded && selected.contains(&set) {
                update(
                    &card.set_quote,
                    present("Whole set", &set, &selected, &quotes, now),
                );
            }
        }
    }

    fn request_mastery_quotes(&self, keys: &[QuoteKey]) {
        let now = Instant::now();
        let changed = self.mastery_helper.quote_request.borrow().as_slice() != keys;
        let due = self
            .mastery_helper
            .quote_requested_at
            .get()
            .is_none_or(|at| now.duration_since(at) >= REFRESH);
        if changed || (due && !keys.is_empty()) {
            *self.mastery_helper.quote_request.borrow_mut() = keys.to_vec();
            self.mastery_helper.quote_requested_at.set(Some(now));
            self.runtime
                .dispatch(SellingIntent::SetMasteryQuotes(keys.to_vec()));
        }
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_card_visibility(move |path, visible| {
        let Some(state) = weak.upgrade() else { return };
        if visible {
            state
                .mastery_helper
                .visible_cards
                .borrow_mut()
                .insert(path.to_string());
        } else {
            state
                .mastery_helper
                .visible_cards
                .borrow_mut()
                .remove(path.as_str());
        }
        if state.mastery_helper.quote_sync_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&state);
        slint::Timer::single_shot(Duration::from_millis(1), move || {
            let Some(state) = weak.upgrade() else { return };
            state.mastery_helper.quote_sync_pending.set(false);
            let Some(ui) = state.ui.upgrade() else { return };
            let slices = state.slices.borrow();
            if ui.get_page() == crate::view::Page::Collection.index() as i32
                && ui.get_mastery_helper_open()
                && crate::collection::helper_holdings(&slices.collection).is_some()
                && slices.mastery.available
            {
                state.sync_mastery_quotes(&ui, &slices);
            } else {
                state.clear_mastery_quotes();
            }
        });
    });
}

fn update(model: &slint::ModelRc<MasteryHelperPrice>, value: MasteryHelperPrice) {
    if model.row_data(0).as_ref() != Some(&value) {
        model.set_row_data(0, value);
    }
}

fn age(timestamp: Option<u64>, now: Option<u64>) -> String {
    match timestamp.zip(now) {
        Some((time, now)) if now >= time => {
            let seconds = now - time;
            if seconds < 60 {
                format!("{seconds}s ago")
            } else {
                format!("{}m ago", seconds / 60)
            }
        }
        _ => "age unknown".to_owned(),
    }
}

fn present(
    name: &str,
    key: &QuoteKey,
    selected: &BTreeSet<QuoteKey>,
    quotes: &BTreeMap<&QuoteKey, &PartQuote>,
    now: Option<u64>,
) -> MasteryHelperPrice {
    let prefix = if key.kind == QuoteKind::Set {
        "Whole set · "
    } else {
        ""
    };
    let (label, detail) = if !selected.contains(key) {
        (
            format!("{prefix}Price not loaded"),
            "PC, crossplay off · too many parts on this page".to_owned(),
        )
    } else if let Some(item) = quotes.get(key) {
        let expired = item
            .fetched_at
            .zip(now)
            .is_some_and(|(at, now)| now.saturating_sub(at) >= 300);
        match (item.status, item.quote) {
            (QuoteStatus::Available | QuoteStatus::Stale, Some(quote)) => {
                let scaled = u64::from(quote.platinum) * 100;
                let n = u64::from(quote.per_trade);
                let rounded = (scaled + n / 2) / n;
                let approx = if scaled % n == 0 { "" } else { "≈" };
                let value = if rounded % 100 == 0 {
                    format!("{}", rounded / 100)
                } else {
                    format!("{}.{:02}", rounded / 100, rounded % 100)
                };
                let stale = if item.status == QuoteStatus::Stale || expired {
                    "Stale · "
                } else {
                    "Live · "
                };
                (
                    format!("{prefix}{stale}{approx}{value}p each"),
                    format!(
                        "PC, crossplay off · {}p / {} · {} in stock · {}",
                        quote.platinum,
                        quote.per_trade,
                        quote.stock,
                        age(item.fetched_at, now)
                    ),
                )
            }
            (QuoteStatus::NoSellers, _) if !expired => (
                format!("{prefix}No online asks"),
                format!("PC, crossplay off · checked {}", age(item.fetched_at, now)),
            ),
            (QuoteStatus::Unavailable, _) => (
                format!("{prefix}Price unavailable"),
                "PC, crossplay off · retry pending".to_owned(),
            ),
            _ => (
                format!("{prefix}Checking price"),
                "PC, crossplay off · online sellers".to_owned(),
            ),
        }
    } else {
        (
            format!("{prefix}Checking price"),
            "PC, crossplay off · online sellers".to_owned(),
        )
    };
    MasteryHelperPrice {
        visible: true,
        accessible: format!("{name}: {label}; {detail}").into(),
        label: label.into(),
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warframe_market::LiveQuote;

    #[test]
    fn price_labels_show_exact_lots_context_age_and_stale_or_missing_states() {
        let key = QuoteKey {
            path: "/Lotus/Part".into(),
            kind: QuoteKind::Part,
        };
        let selected = [key.clone()].into_iter().collect();
        let item = PartQuote {
            key: key.clone(),
            status: QuoteStatus::Available,
            quote: Some(LiveQuote {
                platinum: 7,
                per_trade: 6,
                stock: 12,
            }),
            fetched_at: Some(100),
        };
        let quotes = [(&key, &item)].into_iter().collect();
        let price = present("Part", &key, &selected, &quotes, Some(190));
        assert_eq!(price.label, "Live · ≈1.17p each");
        assert!(price.accessible.contains("PC, crossplay off"));
        assert!(price.detail.contains("7p / 6 · 12 in stock · 1m ago"));
        let stale = present("Part", &key, &selected, &quotes, Some(500));
        assert!(stale.label.starts_with("Stale"));
        let missing = PartQuote {
            key: key.clone(),
            status: QuoteStatus::NoSellers,
            quote: None,
            fetched_at: Some(100),
        };
        let quotes = [(&key, &missing)].into_iter().collect();
        assert_eq!(
            present("Part", &key, &selected, &quotes, Some(110)).label,
            "No online asks"
        );
        let unavailable = PartQuote {
            key: key.clone(),
            status: QuoteStatus::Unavailable,
            quote: None,
            fetched_at: None,
        };
        let quotes = [(&key, &unavailable)].into_iter().collect();
        assert_eq!(
            present("Part", &key, &selected, &quotes, Some(110)).label,
            "Price unavailable"
        );
    }
}
