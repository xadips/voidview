use super::{Inspection, State, key_for};
use crate::{MainWindow, MarketBrowseItem};
use runtime::market::MarketItemOption;
use slint::{Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const PAGE: usize = 50;
/// Positions refer to the actionable slice followed by the browse-only slice.
/// Keep the original table alive so the row a player selects always names the
/// same item they saw, even when the public catalogue refreshes.
#[derive(Default)]
pub(in crate::shell) struct Browse {
    items: Arc<[MarketItemOption]>,
    browse_only: Arc<[MarketItemOption]>,
    names: Vec<(String, usize)>,
    identities: HashMap<String, Option<String>>,
    estimates: runtime::selling::DailyEstimates,
    matches: Vec<usize>,
    query: String,
    page: i32,
    status: Option<runtime::selling::Listings>,
}

impl Browse {
    fn update(&mut self, slices: &runtime::Slices, query: &str, page: i32) -> bool {
        let market = &slices.market;
        let reload = !Arc::ptr_eq(&self.items, &market.item_options)
            || !Arc::ptr_eq(&self.browse_only, &market.browse_only);
        if reload {
            self.items = market.item_options.clone();
            self.browse_only = market.browse_only.clone();
            self.identities.clear();
            for (item, supported) in self
                .items
                .iter()
                .map(|item| (item, true))
                .chain(self.browse_only.iter().map(|item| (item, false)))
            {
                self.identities
                    .entry(item.name.clone())
                    .and_modify(|id| *id = None)
                    .or_insert_with(|| supported.then(|| item.item_id.clone()));
            }
            self.names = self
                .items
                .iter()
                .chain(self.browse_only.iter())
                .enumerate()
                .map(|(index, item)| (item.name.to_lowercase(), index))
                .collect();
            self.names.sort_unstable();
        }
        if reload || self.query != query {
            self.query = query.to_owned();
            let lower = query.to_lowercase();
            let words: Vec<_> = lower.split_whitespace().collect();
            let mut other = Vec::new();
            self.matches.clear();
            for (name, index) in &self.names {
                if words.iter().all(|word| name.contains(word)) {
                    if words.first().is_none_or(|word| name.starts_with(word)) {
                        self.matches.push(*index);
                    } else {
                        other.push(*index);
                    }
                }
            }
            self.matches.extend(other);
        } else if self.page == page
            && self.status == Some(slices.selling.listings)
            && self.estimates == slices.selling.estimates
        {
            return false;
        }
        self.estimates = slices.selling.estimates.clone();
        self.status = Some(slices.selling.listings);
        self.page = page;
        true
    }

    fn unique_identity(&self, name: &str, id: &str) -> bool {
        self.identities.get(name).and_then(Option::as_deref) == Some(id)
    }

    pub(super) fn inspection_estimate(&self, inspection: &Inspection) -> String {
        let estimate = self
            .unique_identity(&inspection.name, &inspection.key.item_id)
            .then(|| {
                self.estimates.price(
                    &inspection.name,
                    inspection.key.subtype.as_deref(),
                    inspection.key.rank,
                )
            })
            .flatten();
        match (estimate, self.estimates.dump_date()) {
            (Some(price), Some(date)) => format!("Est. {price}p · {date}"),
            _ => "Est. —".to_owned(),
        }
    }

    fn item(&self, index: usize) -> (&MarketItemOption, bool) {
        if let Some(item) = self.items.get(index) {
            (item, true)
        } else {
            (&self.browse_only[index - self.items.len()], false)
        }
    }
}

fn browse_estimate(
    option: &MarketItemOption,
    unique: bool,
    estimates: &runtime::selling::DailyEstimates,
) -> String {
    let key = key_for(option, None, None);
    let label = [key.rank.map(|rank| format!("R{rank}")), key.subtype.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let price = unique
        .then(|| estimates.price(&option.name, key.subtype.as_deref(), key.rank))
        .flatten();
    let value = price.map_or_else(|| "—".to_owned(), |price| format!("≈ {price}p"));
    if label.is_empty() {
        value
    } else {
        format!("{label} · {value}")
    }
}

fn safe_url(slug: Option<&str>) -> Option<String> {
    let slug = slug?;
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    Some(format!("https://warframe.market/items/{slug}"))
}
impl State {
    pub(super) fn refresh_buy_catalogue(&self, ui: &MainWindow, slices: &runtime::Slices) {
        if !ui.get_market_show_buy() {
            return;
        }
        let mut browse = self.buy.borrow_mut();
        if !browse.update(slices, &ui.get_market_buy_query(), ui.get_market_buy_page()) {
            return;
        }
        let found = &browse.matches;
        let pages = found.len().max(1).div_ceil(PAGE);
        let page = usize::try_from(ui.get_market_buy_page())
            .unwrap_or_default()
            .min(pages - 1);
        ui.set_market_buy_page(page as i32);
        let data = found
            .iter()
            .skip(page * PAGE)
            .take(PAGE)
            .map(|&index| browse.item(index))
            .map(|(item, supported)| MarketBrowseItem {
                name: item.name.as_str().into(),
                external: !supported,
                estimate: browse_estimate(
                    item,
                    supported && browse.unique_identity(&item.name, &item.item_id),
                    &browse.estimates,
                )
                .into(),
            })
            .collect::<Vec<_>>();
        let current = ui.get_market_buy_items();
        if current.row_count() != data.len() || current.iter().zip(&data).any(|(a, b)| a != *b) {
            ui.set_market_buy_items(ModelRc::new(VecModel::from(data)));
        }
        ui.set_market_buy_estimate_date(
            browse
                .estimates
                .dump_date()
                .map_or_else(
                    || "Daily estimates unavailable".to_owned(),
                    |date| format!("Daily estimates · {date}"),
                )
                .into(),
        );
        let text = if slices.market.item_options.is_empty() && slices.market.browse_only.is_empty()
        {
            match slices.selling.listings {
                runtime::selling::Listings::Unavailable => "Market catalogue unavailable.",
                runtime::selling::Listings::Available => "Market catalogue is empty.",
                _ => "Loading market catalogue…",
            }
            .to_owned()
        } else if found.is_empty() {
            "No matching items.".to_owned()
        } else {
            match found.len() {
                1 => "1 item".to_owned(),
                n if pages == 1 => format!("{n} items"),
                n => format!("{n} items · Page {} of {pages}", page + 1),
            }
        };
        ui.set_market_buy_status(text.into());
        ui.set_market_buy_can_retry(
            slices.selling.listings == runtime::selling::Listings::Unavailable,
        );
        ui.set_market_buy_can_previous(page > 0);
        ui.set_market_buy_can_next(page + 1 < pages);
    }
}
pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_market_buy_retry(move || {
        if let Some(state) = weak.upgrade() {
            state
                .runtime
                .dispatch(runtime::selling::SellingIntent::RefreshListings);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_buy_search(move |_| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            ui.set_market_buy_page(0);
            state.refresh_buy_catalogue(&ui, &state.slices.borrow());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_buy_paginate(move |delta| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            ui.set_market_buy_page((ui.get_market_buy_page() + delta).max(0));
            state.refresh_buy_catalogue(&ui, &state.slices.borrow());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_market_buy_open(move |index| {
        let Some(state) = weak.upgrade() else {
            return Default::default();
        };
        let Some(ui) = state.ui.upgrade() else {
            return Default::default();
        };
        let selected = usize::try_from(index)
            .ok()
            .filter(|&i| i < PAGE)
            .and_then(|i| {
                let browse = state.buy.borrow();
                let offset = usize::try_from(ui.get_market_buy_page()).ok()? * PAGE;
                let (item, supported) = browse.item(*browse.matches.get(offset + i)?);
                Some((item.clone(), supported))
            });
        if let Some((option, supported)) = selected {
            if !supported {
                return safe_url(option.slug.as_deref()).unwrap_or_default().into();
            }
            state.open_public_listings(
                &ui,
                Inspection {
                    key: key_for(&option, None, None),
                    name: option.name,
                    slug: option.slug,
                    buy: true,
                    own_order_ids: None,
                    edit_order: None,
                },
            );
        }
        Default::default()
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    fn option() -> MarketItemOption {
        MarketItemOption {
            item_id: "one".into(),
            name: "Example".into(),
            slug: None,
            max_rank: Some(5),
            default_rank: 0,
            subtypes: vec!["Intact".to_owned(), "Radiant".to_owned()].into(),
            per_trade: None,
            is_set: false,
        }
    }

    #[test]
    fn browse_labels_default_variant_even_when_price_is_missing() {
        let estimates = runtime::selling::DailyEstimates::default();
        assert_eq!(
            browse_estimate(&option(), true, &estimates),
            "R0 · Intact · —"
        );
        let mut charged = option();
        charged.max_rank = Some(3);
        charged.default_rank = 3;
        charged.subtypes = Arc::default();
        assert_eq!(browse_estimate(&charged, true, &estimates), "R3 · —");
        let mut plain = option();
        plain.max_rank = None;
        plain.subtypes = Arc::default();
        assert_eq!(browse_estimate(&plain, true, &estimates), "—");
    }

    #[test]
    fn catalogue_changes_rebuild_name_counts_and_matches() {
        let mut slices = runtime::Slices::default();
        Arc::make_mut(&mut slices.market).item_options = vec![option(), option()].into();
        let mut browse = Browse::default();
        assert!(browse.update(&slices, "example", 0));
        assert!(!browse.unique_identity("Example", "one"));
        assert_eq!(browse.matches.len(), 2);
        assert!(!browse.update(&slices, "example", 0));
        Arc::make_mut(&mut slices.market).item_options = vec![option()].into();
        assert!(browse.update(&slices, "example", 0));
        assert!(browse.unique_identity("Example", "one"));
        assert!(!browse.unique_identity("Example", "other"));
        Arc::make_mut(&mut slices.market).browse_only = vec![option()].into();
        assert!(browse.update(&slices, "example", 0));
        assert!(!browse.unique_identity("Example", "one"));
        Arc::make_mut(&mut slices.market).item_options = Arc::default();
        assert!(browse.update(&slices, "example", 0));
        assert!(!browse.unique_identity("Example", "one"));
    }

    #[test]
    fn urls_reject_injection() {
        assert!(safe_url(Some("ayatan_ana_sculpture")).is_some());
        assert!(safe_url(Some("//evil")).is_none());
        assert!(safe_url(Some("foo?bar")).is_none());
    }
}
