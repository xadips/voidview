use std::collections::HashSet;
use std::rc::Rc;

use runtime::market::OrderSide;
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
}

impl State {
    pub(super) fn open_inventory_book(
        &self,
        ui: &MainWindow,
        key: BookKey,
        name: String,
        slug: Option<String>,
        buy: bool,
    ) {
        self.open_public_listings(
            ui,
            Inspection {
                key,
                name,
                slug,
                buy,
                own_order_ids: None,
            },
        );
    }

    fn open_public_listings(&self, ui: &MainWindow, inspection: Inspection) {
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
        ui.set_public_listings_buy(inspection.buy);
        ui.set_public_listings_other_traders(inspection.own_order_ids.is_some());
        ui.set_public_listings_url(
            inspection
                .slug
                .as_deref()
                .map_or_else(String::new, |slug| {
                    format!("https://warframe.market/items/{slug}")
                })
                .into(),
        );
        *self.public_listings.borrow_mut() = Some(inspection);
        self.refresh_public_listings(ui, &self.slices.borrow(), platform::unix_now().unwrap_or(0));
        ui.set_public_listings_open(true);
        self.update_market_book_requests();
    }

    pub(super) fn set_market_visible_books(&self, keys: Vec<BookKey>) {
        if *self.market_visible_books.borrow() != keys {
            self.market_visible_books.replace(keys);
            self.update_market_book_requests();
        }
    }

    fn update_market_book_requests(&self) {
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
        if self.public_listings.borrow_mut().take().is_some() {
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
        let inspection = self.public_listings.borrow();
        let Some(inspection) = inspection.as_ref() else {
            return;
        };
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

        let (sells, buys) = book.map_or_else(
            || (Vec::new(), Vec::new()),
            |book| {
                let sells = book.sells.iter();
                let buys = book.buys.iter();
                let mut rows = [Vec::new(), Vec::new()];
                for (dest, offers) in rows.iter_mut().zip([sells, buys]) {
                    for offer in offers.filter(|offer| {
                        inspection.own_order_ids.is_none()
                            || offer.id.as_deref().is_some_and(|id| !own_ids.contains(id))
                    }) {
                        let quote = offer.quote;
                        let presence = match offer.status {
                            OnlineStatus::Online => "Online",
                            OnlineStatus::InGame => "In game",
                        };
                        dest.push(listing_card(
                            quote.platinum,
                            quote.per_trade,
                            quote.stock,
                            presence,
                        ));
                    }
                }
                let [sells, buys] = rows;
                (sells, buys)
            },
        );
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
    }
}

fn model_changed(model: &ModelRc<PublicListingCard>, rows: &[PublicListingCard]) -> bool {
    model.row_count() != rows.len() || model.iter().zip(rows).any(|(old, new)| old != *new)
}

fn listing_card(platinum: u32, lot: u32, stock: u32, presence: &str) -> PublicListingCard {
    let unit = if platinum.is_multiple_of(lot) {
        format!("{}p / unit", platinum / lot)
    } else {
        let approx = if (u64::from(platinum) * 100).is_multiple_of(u64::from(lot)) {
            ""
        } else {
            "≈"
        };
        format!(
            "{approx}{:.2}p / unit",
            f64::from(platinum) / f64::from(lot)
        )
    };
    PublicListingCard {
        unit: unit.into(),
        trade: format!("{platinum}p / {lot}").into(),
        stock: format!("{stock} in stock").into(),
        presence: presence.into(),
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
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
                })
                .or_else(|| {
                    let order = slices.market.orders.iter().find(|order| {
                        order.row_id.as_deref() == Some(id.as_str())
                            && order.status == runtime::market::OrderStatus::Missing
                            && !order.item_id.is_empty()
                    })?;
                    Some(Inspection {
                        key: BookKey {
                            item_id: order.item_id.clone(),
                            rank: order.rank,
                            subtype: order.subtype.clone(),
                            per_trade: order.listing_per_trade,
                        },
                        name: order.name.clone()?,
                        slug: order.listing_slug.clone(),
                        buy,
                        own_order_ids: None,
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
                    key: BookKey {
                        item_id: row.item_id.clone(),
                        rank: row.rank,
                        subtype: row.subtype.clone(),
                        per_trade: row.listing_per_trade,
                    },
                    name: row.name.clone().unwrap_or_else(|| "Market item".into()),
                    slug: row.listing_slug.clone(),
                    buy: row.side == OrderSide::Buy,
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
