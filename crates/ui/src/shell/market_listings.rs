mod browse;
mod composer;
mod history;

pub(super) use browse::Browse;
pub(super) use composer::Composer;

use std::collections::HashSet;
use std::rc::Rc;

use runtime::market::{MarketItemOption, OrderSide};
use runtime::mastery_prices::{BookKey, OnlineStatus, QuoteStatus};
use runtime::selling::SellingIntent;
use slint::{Model, ModelRc, VecModel};

use super::State;
use crate::{MainWindow, PublicListingCard};

pub(super) struct Inspection {
    key: BookKey,
    name: String,
    slug: Option<String>,
    buy: bool,
    own_order_ids: Option<HashSet<String>>,
    edit_order: Option<runtime::market::OrderRow>,
}

/// The book identity an item, rank and subtype name: a ranked item always has a rank (the unranked
/// stack is rank 0) and an item with subtypes always one of them.
fn key_for(option: &MarketItemOption, rank: Option<u32>, subtype: Option<&str>) -> BookKey {
    BookKey {
        item_id: option.item_id.clone(),
        rank: option.max_rank.map(|max| rank.unwrap_or(0).min(max)),
        subtype: if option.subtypes.is_empty() {
            None
        } else {
            Some(
                subtype
                    .filter(|wanted| option.subtypes.iter().any(|own| own == wanted))
                    .unwrap_or(option.subtypes[0].as_str())
                    .to_owned(),
            )
        },
        per_trade: option.per_trade,
    }
}

impl State {
    fn open_public_listings(&self, ui: &MainWindow, inspection: Inspection) {
        if inspection.buy && ui.get_market_show_buy() {
            self.prepare_buy_art(ui, &inspection.key.item_id, &inspection.name);
        } else {
            self.clear_buy_art(ui);
            ui.set_public_listings_estimate("".into());
        }
        Self::publish_inspection_header(ui, &inspection);
        ui.set_public_listings_buy(inspection.buy && !ui.get_market_show_buy());
        ui.set_public_listings_other_traders(inspection.own_order_ids.is_some());
        self.begin_composer(ui, &inspection);
        *self.public_listings.borrow_mut() = Some(inspection);
        self.refresh_public_listings(ui, &self.slices.borrow(), platform::unix_now().unwrap_or(0));
        ui.set_public_listings_open(true);
        self.update_market_book_requests();
    }

    /// The title, variant and external link of the item being inspected.
    fn publish_inspection_header(ui: &MainWindow, inspection: &Inspection) {
        let key = &inspection.key;
        let variant = [
            key.rank.map(|rank| format!("Rank {rank}")),
            key.subtype.as_deref().map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        ui.set_public_listings_title(inspection.name.clone().into());
        ui.set_public_listings_variant(variant.into());
        ui.set_public_listings_url(
            inspection
                .slug
                .as_deref()
                .map_or_else(String::new, |slug| {
                    format!("https://warframe.market/items/{slug}")
                })
                .into(),
        );
    }

    pub(super) fn set_market_visible_books(&self, keys: Vec<BookKey>) {
        if *self.market_visible_books.borrow() != keys {
            self.market_visible_books.replace(keys);
            self.update_market_book_requests();
        }
    }

    pub(super) fn update_market_book_requests(&self) {
        let open = self.public_listings.borrow();
        let visible = self.market_visible_books.borrow();
        let mut seen = std::collections::BTreeSet::new();
        let keys: Vec<_> = open
            .iter()
            .map(|inspection| &inspection.key)
            .chain(visible.iter())
            .filter(|key| seen.insert(*key))
            .take(runtime::mastery_prices::MAX_VISIBLE)
            .cloned()
            .collect();
        if *self.market_book_requests.borrow() != keys {
            self.market_book_requests.replace(keys.clone());
            self.runtime.dispatch(SellingIntent::SetPublicBooks(keys));
        }
    }

    pub(super) fn close_public_listings(&self, ui: &MainWindow) {
        self.clear_buy_art(ui);
        ui.set_public_listings_estimate("".into());
        if self.public_listings.borrow_mut().take().is_some() {
            self.runtime.dispatch(SellingIntent::SetHistory(None));
            ui.set_public_listings_open(false);
            self.update_market_book_requests();
        }
    }

    pub(super) fn refresh_public_listings(
        &self,
        ui: &MainWindow,
        slices: &runtime::Slices,
        now: u64,
    ) {
        self.refresh_buy_catalogue(ui, slices);
        self.refresh_history_view(ui, slices);
        let inspection = self.public_listings.borrow();
        let Some(inspection) = inspection.as_ref() else {
            return;
        };
        let estimate = if inspection.buy && ui.get_market_show_buy() {
            self.buy.borrow().inspection_estimate(inspection)
        } else {
            String::new()
        };
        ui.set_public_listings_estimate(estimate.into());
        let row = slices
            .selling
            .public_books
            .iter()
            .find(|row| row.key == inspection.key);
        let status = row.map_or(QuoteStatus::Loading, |row| row.status);
        ui.set_public_listings_status(
            match status {
                QuoteStatus::Loading => "Loading listings…",
                QuoteStatus::Available | QuoteStatus::NoSellers => "Current listings",
                QuoteStatus::Unavailable => "Listings unavailable",
                QuoteStatus::Stale => "Stale listings",
            }
            .into(),
        );
        ui.set_public_listings_age(
            row.and_then(|row| row.fetched_at)
                .map_or_else(String::new, |at| {
                    format!("Fetched {} ago", crate::view::age(now, at))
                })
                .into(),
        );
        let book = row.and_then(|row| row.book.as_deref());
        let offers = visible_offers(slices, inspection);

        let mut best = [None, None];
        let mut rows = [Vec::new(), Vec::new()];
        for (side, (dest, offers)) in rows.iter_mut().zip(&offers).enumerate() {
            for offer in offers {
                best[side].get_or_insert((offer.platinum, offer.lot));
                dest.push(listing_card(
                    offer.platinum,
                    offer.lot,
                    offer.stock,
                    offer.status,
                    offer.trader.as_deref(),
                ));
            }
        }
        let [sells, buys] = rows;
        self.note_book(book.is_some(), best);
        ui.set_public_listings_sell_status(
            if book.is_some() && sells.is_empty() {
                "No eligible sell listings"
            } else {
                ""
            }
            .into(),
        );
        ui.set_public_listings_buy_status(
            if book.is_some() && buys.is_empty() {
                "No eligible buy listings"
            } else {
                ""
            }
            .into(),
        );
        if model_changed(&ui.get_public_listings_sells(), &sells) {
            ui.set_public_listings_sells(ModelRc::new(VecModel::from(sells)));
        }
        if model_changed(&ui.get_public_listings_buys(), &buys) {
            ui.set_public_listings_buys(ModelRc::new(VecModel::from(buys)));
        }
        self.refresh_composer(ui, slices, inspection);
    }
}

/// One displayed listing, as the rows and the whisper callback both need it.
struct Offer {
    platinum: u32,
    lot: u32,
    stock: u32,
    status: OnlineStatus,
    /// The trader's plain name, held here only to draw the row and compose a copied whisper.
    trader: Option<String>,
}

/// The listings shown for the open book, sells then buys, without the user's own orders when the
/// popup excludes them. The rows and the whisper callback index into the same lists.
fn visible_offers(slices: &runtime::Slices, inspection: &Inspection) -> [Vec<Offer>; 2] {
    let row = slices
        .selling
        .public_books
        .iter()
        .find(|row| row.key == inspection.key);
    let Some(book) = row.and_then(|row| row.book.as_deref()) else {
        return [Vec::new(), Vec::new()];
    };
    let own_ids: HashSet<&str> = if let Some(known_ids) = &inspection.own_order_ids {
        slices
            .market
            .orders
            .iter()
            .map(|order| order.order_id.as_str())
            .chain(known_ids.iter().map(String::as_str))
            .collect()
    } else {
        HashSet::new()
    };
    [&book.sells, &book.buys].map(|offers| {
        offers
            .iter()
            .filter(|offer| {
                inspection.own_order_ids.is_none()
                    || offer.id.as_deref().is_some_and(|id| !own_ids.contains(id))
            })
            .map(|offer| Offer {
                platinum: offer.quote.platinum,
                lot: offer.quote.per_trade,
                stock: offer.quote.stock,
                status: offer.status,
                trader: offer.trader.clone(),
            })
            .collect()
    })
}

fn model_changed(model: &ModelRc<PublicListingCard>, rows: &[PublicListingCard]) -> bool {
    model.row_count() != rows.len() || model.iter().zip(rows).any(|(old, new)| old != *new)
}

/// The presence code `market-listings.slint` colours the status column by.
fn presence_code(status: OnlineStatus) -> i32 {
    match status {
        OnlineStatus::Online => 1,
        OnlineStatus::InGame => 2,
    }
}

fn listing_card(
    platinum: u32,
    lot: u32,
    stock: u32,
    status: OnlineStatus,
    trader: Option<&str>,
) -> PublicListingCard {
    let unit_value = if platinum.is_multiple_of(lot) {
        (platinum / lot).to_string()
    } else {
        let approx = if (u64::from(platinum) * 100).is_multiple_of(u64::from(lot)) {
            ""
        } else {
            "≈"
        };
        format!("{approx}{:.2}", f64::from(platinum) / f64::from(lot))
    };
    let presence = match status {
        OnlineStatus::Online => "Online",
        OnlineStatus::InGame => "In game",
    };
    PublicListingCard {
        unit: format!("{unit_value}p / unit").into(),
        unit_value: unit_value.into(),
        trade: format!("{platinum}p / {lot}").into(),
        lot_value: platinum.to_string().into(),
        lot_count: lot.to_string().into(),
        stock: format!("{stock} in stock").into(),
        stock_count: stock.to_string().into(),
        presence: presence.into(),
        presence_status: presence_code(status),
        trader: trader.unwrap_or_default().into(),
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    composer::wire(ui, state);
    history::wire(ui, state);
    browse::wire(ui, state);
    wire_whisper(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_public_listings_inventory(move |id, buy| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let inspection = {
            let slices = state.slices.borrow();
            slices
                .selling
                .rows
                .iter()
                .find(|row| row.item.id == id.as_str() && !row.listing_id.is_empty())
                .map(|row| Inspection {
                    key: BookKey {
                        item_id: row.listing_id.clone(),
                        rank: row.listing_rank,
                        subtype: row.listing_subtype.clone(),
                        per_trade: row.listing_per_trade,
                    },
                    name: row.item.name.clone(),
                    slug: row.listing_slug.clone(),
                    buy,
                    own_order_ids: None,
                    edit_order: None,
                })
                .or_else(|| {
                    let order = slices.market.orders.iter().find(|order| {
                        order.row_id.as_deref() == Some(id.as_str())
                            && order.status == runtime::market::OrderStatus::Missing
                            && !order.item_id.is_empty()
                    })?;
                    Some(Inspection {
                        key: order.book_key(),
                        name: order.name.clone()?,
                        slug: order.listing_slug.clone(),
                        buy,
                        own_order_ids: None,
                        edit_order: None,
                    })
                })
        };
        if let Some(inspection) = inspection {
            state.open_public_listings(&ui, inspection);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_compare(move |id| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let inspection = {
            let slices = state.slices.borrow();
            slices
                .market
                .orders
                .iter()
                .find(|row| row.order_id == id.as_str() && crate::market_orders::can_compare(row))
                .map(|row| Inspection {
                    key: row.book_key(),
                    name: row.name.clone().unwrap_or_else(|| "Market item".into()),
                    slug: row.listing_slug.clone(),
                    buy: row.side == OrderSide::Buy,
                    edit_order: Some(row.clone()),
                    own_order_ids: Some(
                        slices
                            .market
                            .orders
                            .iter()
                            .map(|order| order.order_id.clone())
                            .collect(),
                    ),
                })
        };
        if let Some(inspection) = inspection {
            state.open_public_listings(&ui, inspection);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_close(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.close_public_listings(&ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_refresh(move || {
        if let Some(state) = weak.upgrade()
            && let Some(inspection) = state.public_listings.borrow().as_ref()
        {
            state
                .runtime
                .dispatch(SellingIntent::RefreshPublicBook(inspection.key.clone()));
        }
    });
}

/// Composes a row's whisper only when its Copy button asks for it.
fn wire_whisper(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_public_listings_whisper(move |buying, index| {
        let Some(state) = weak.upgrade() else {
            return Default::default();
        };
        let inspection = state.public_listings.borrow();
        let Some(inspection) = inspection.as_ref() else {
            return Default::default();
        };
        let mut offers = visible_offers(&state.slices.borrow(), inspection);
        let side = usize::from(buying);
        let Some(offer) = usize::try_from(index)
            .ok()
            .and_then(|index| offers[side].get_mut(index))
        else {
            return Default::default();
        };
        offer
            .trader
            .as_deref()
            .map(|trader| {
                composer::whisper_message(
                    trader,
                    // A sell listing is a trader selling, so the message buys.
                    side == 0,
                    &inspection.name,
                    (inspection.key.rank, inspection.key.subtype.as_deref()),
                    (offer.lot, offer.platinum),
                )
            })
            .unwrap_or_default()
            .into()
    });
}
