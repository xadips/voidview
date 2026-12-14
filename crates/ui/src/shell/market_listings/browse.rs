use super::{Inspection, State, composer};
use crate::{MainWindow, MarketBrowseItem};
use runtime::market::MarketItemOption;
use slint::{Model, ModelRc, VecModel};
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
        } else if self.page == page && self.status == Some(slices.selling.listings) {
            return false;
        }
        self.status = Some(slices.selling.listings);
        self.page = page;
        true
    }

    fn item(&self, index: usize) -> (&MarketItemOption, bool) {
        if let Some(item) = self.items.get(index) {
            (item, true)
        } else {
            (&self.browse_only[index - self.items.len()], false)
        }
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
            })
            .collect::<Vec<_>>();
        let current = ui.get_market_buy_items();
        if current.row_count() != data.len() || current.iter().zip(&data).any(|(a, b)| a != *b) {
            ui.set_market_buy_items(ModelRc::new(VecModel::from(data)));
        }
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
                    key: composer::key_for(&option, None, None),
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
    #[test]
    fn urls_reject_injection() {
        assert!(safe_url(Some("ayatan_ana_sculpture")).is_some());
        assert!(safe_url(Some("//evil")).is_none());
        assert!(safe_url(Some("foo?bar")).is_none());
    }
}
