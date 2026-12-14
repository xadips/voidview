//! The order composer beside the public listings: place a sell or a buy for the item being
//! inspected. The panel shows state and reports edits; every rule lives here.

use std::rc::Rc;

use runtime::access::AccessMode;
use runtime::market::{
    BuyOrderRequest, LinkState, MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY, MarketIntent,
    MarketItemOption, NOT_LINKED,
};
use runtime::mastery_prices::BookKey;
use runtime::{BackendError, IntentError, IntentId, Outcome, Slices};
use slint::{Model, ModelRc, SharedString, VecModel};

use super::Inspection;
use crate::shell::State;
use crate::shell::selling::{PublishIssue, check_publish, market_failure_text, publish_intent};
use crate::{MainWindow, PriceLine};

const SUGGESTIONS: usize = 100;

/// The composer's own state; the inspected item itself lives in the `Inspection`.
#[derive(Default)]
pub(in crate::shell) struct Composer {
    /// The order type: Want to Buy when set.
    buy: bool,
    /// The market's entry for the inspected item, once the item table is loaded.
    option: Option<MarketItemOption>,
    suggestions: Vec<MarketItemOption>,
    /// The player typed a price, so no default replaces it.
    price_edited: bool,
    /// The last price the composer wrote itself.
    auto_price: String,
    /// The book and side the default price was last filled for.
    filled_for: Option<(BookKey, bool)>,
    book_ready: bool,
    /// The top of each side's displayed book as `(platinum, lot)`: sells, then buys.
    best: [Option<(u32, u32)>; 2],
    pending: Option<(IntentId, String)>,
    /// Whether the pending write originated in the currently open composer.
    pending_owner: bool,
    result: String,
}

/// What a post would do, decided before any number is read.
enum Plan {
    Edit {
        order_id: String,
        old_platinum: u32,
        old_quantity: u32,
        current_quantity: u32,
        lot: u32,
        buy: bool,
    },
    Buy {
        item: MarketItemOption,
    },
    Sell {
        row_id: String,
        limit: (u32, u32),
    },
}

impl Plan {
    fn edit_intent(
        &self,
        price: Option<u32>,
        quantity: Option<u32>,
    ) -> Result<Option<MarketIntent>, String> {
        let Self::Edit {
            order_id,
            old_platinum,
            old_quantity,
            current_quantity,
            lot,
            buy,
        } = self
        else {
            unreachable!("edit_intent requires an edit plan");
        };
        let platinum = price.ok_or_else(|| format!("Price must be 1–{MAX_ORDER_PLATINUM}."))?;
        let quantity = if *buy {
            *old_quantity
        } else {
            quantity.ok_or_else(|| format!("Quantity must be 1–{MAX_ORDER_QUANTITY}."))?
        };
        if !*buy && !quantity.is_multiple_of(*lot) {
            return Err(format!(
                "Quantity must be a multiple of the {lot}-unit lot."
            ));
        }
        if platinum == *old_platinum && quantity == *old_quantity {
            return Ok(None);
        }
        let intent = if *buy || quantity == *old_quantity {
            MarketIntent::SetOrderPrice {
                order_id: order_id.clone(),
                old_platinum: *old_platinum,
                platinum,
            }
        } else {
            if current_quantity != old_quantity {
                return Err("Order terms changed. Reopen Compare to update the order.".into());
            }
            MarketIntent::UpdateOrder {
                order_id: order_id.clone(),
                platinum,
                quantity,
            }
        };
        Ok(Some(intent))
    }
}

/// A listing's whisper: the message a player pastes into the game chat.
///
/// `buying` is the message's own side: it buys from a seller's listing and sells to a buyer's.
/// Control characters and quotes are removed from the item text, so a name can never end the
/// quoted part early or add a line.
pub(super) fn whisper_message(
    trader: &str,
    buying: bool,
    item: &str,
    (rank, subtype): (Option<u32>, Option<&str>),
    (lot, platinum): (u32, u32),
) -> String {
    let mut label = item.to_owned();
    if let Some(rank) = rank {
        label.push_str(&format!(" (rank {rank})"));
    }
    if let Some(subtype) = subtype {
        label.push_str(&format!(" ({subtype})"));
    }
    label.retain(|c| !c.is_control() && c != '"');
    let lots = if lot > 1 {
        format!(" x{lot}")
    } else {
        String::new()
    };
    let verb = if buying { "buy" } else { "sell" };
    format!(
        "/w {trader} Hi! I want to {verb}: \"{label}\"{lots} for {platinum} platinum. (warframe.market)"
    )
}

/// The integer price that meets the top of a side's book: a sell at the lowest ask rounded down, a
/// buy at the highest bid rounded up, never below 1.
fn default_price(buy: bool, best: Option<(u32, u32)>) -> Option<u32> {
    let (platinum, lot) = best?;
    let lot = lot.max(1);
    let unit = if buy {
        platinum.div_ceil(lot)
    } else {
        platinum / lot
    };
    Some(unit.clamp(1, MAX_ORDER_PLATINUM))
}

fn find_option(slices: &Slices, item_id: &str) -> Option<MarketItemOption> {
    slices
        .market
        .item_options
        .iter()
        .find(|option| option.item_id == item_id)
        .cloned()
}

/// The book identity an item, rank and subtype name: a ranked item always has a rank (the unranked
/// stack is rank 0) and an item with subtypes always one of them.
pub(super) fn key_for(
    option: &MarketItemOption,
    rank: Option<u32>,
    subtype: Option<&str>,
) -> BookKey {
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

fn lot_of(key: &BookKey) -> u32 {
    key.per_trade.unwrap_or(1).max(1)
}

fn strings(values: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    ))
}

fn set_strings(
    current: &ModelRc<SharedString>,
    next: Vec<String>,
    set: impl FnOnce(ModelRc<SharedString>),
) {
    if current.row_count() != next.len() || current.iter().zip(&next).any(|(a, b)| a != b.as_str())
    {
        set(strings(next));
    }
}

/// Publishes the rank and variant selectors for the chosen item, at the book's own variant.
fn show_variants(ui: &MainWindow, option: Option<&MarketItemOption>, key: &BookKey) {
    let (ranks, subtypes) = option.map_or_else(
        || (Vec::new(), Vec::new()),
        |option| {
            (
                option
                    .max_rank
                    .map(|max| (0..=max).map(|rank| format!("Rank {rank}")).collect())
                    .unwrap_or_default(),
                option.subtypes.to_vec(),
            )
        },
    );
    let rank_index = key
        .rank
        .unwrap_or(0)
        .min(ranks.len().saturating_sub(1) as u32);
    let subtype_index = key
        .subtype
        .as_ref()
        .and_then(|wanted| subtypes.iter().position(|own| own == wanted))
        .unwrap_or(0);
    set_strings(&ui.get_public_listings_rank_options(), ranks, |model| {
        ui.set_public_listings_rank_options(model)
    });
    set_strings(
        &ui.get_public_listings_subtype_options(),
        subtypes,
        |model| ui.set_public_listings_subtype_options(model),
    );
    ui.set_public_listings_rank_index(rank_index as i32);
    ui.set_public_listings_subtype_index(subtype_index as i32);
}

impl State {
    /// Called as the popup opens: the composer starts on the inspected item and its side.
    pub(super) fn begin_composer(&self, ui: &MainWindow, inspection: &Inspection) {
        let option = find_option(&self.slices.borrow(), &inspection.key.item_id);
        {
            let mut composer = self.composer.borrow_mut();
            let pending = composer.pending.take();
            *composer = Composer {
                buy: inspection.buy,
                option,
                pending,
                price_edited: inspection.edit_order.is_some(),
                ..Composer::default()
            };
        }
        ui.set_public_listings_edit_order(inspection.edit_order.is_some());
        ui.set_public_listings_order_buy(inspection.buy);
        ui.set_public_listings_order_visible(true);
        ui.set_public_listings_item_text(inspection.name.clone().into());
        ui.set_public_listings_item_suggestions(strings([]));
        ui.set_public_listings_price(
            inspection
                .edit_order
                .as_ref()
                .map_or_else(String::new, |row| row.platinum.to_string())
                .into(),
        );
        ui.set_public_listings_quantity(
            inspection
                .edit_order
                .as_ref()
                .map_or_else(
                    || lot_of(&inspection.key).to_string(),
                    |row| row.quantity.to_string(),
                )
                .into(),
        );
        ui.set_public_listings_order_result("".into());
    }

    /// Records the top of the displayed book for the default price.
    pub(super) fn note_book(&self, ready: bool, best: [Option<(u32, u32)>; 2]) {
        let mut composer = self.composer.borrow_mut();
        composer.book_ready = ready;
        composer.best = best;
    }

    fn refresh_composer_now(&self, ui: &MainWindow) {
        let inspection = self.public_listings.borrow();
        if let Some(inspection) = inspection.as_ref() {
            self.refresh_composer(ui, &self.slices.borrow(), inspection);
        }
    }

    /// Why a post cannot even start, or what it would do.
    fn plan(
        &self,
        slices: &Slices,
        composer: &Composer,
        inspection: &Inspection,
    ) -> Result<Plan, String> {
        match slices.market.link {
            LinkState::Unlinked => return Err(NOT_LINKED.to_owned()),
            LinkState::NeedsRelink => {
                return Err(runtime::market::failure_message(
                    runtime::market::MarketError::Unauthorized,
                )
                .to_owned());
            }
            LinkState::Linked => {}
        }
        if composer.pending.is_none() && self.market_request_pending() {
            return Err("Another market request is still running.".into());
        }
        if let Some(original) = &inspection.edit_order {
            let current = slices
                .market
                .orders
                .iter()
                .find(|row| row.order_id == original.order_id)
                .ok_or_else(|| "Order unavailable. Refresh orders before updating.".to_owned())?;
            if current.platinum != original.platinum
                || current.item_id != original.item_id
                || current.side != original.side
                || current.rank != original.rank
                || current.subtype != original.subtype
                || current.per_trade != original.per_trade
            {
                return Err("Order terms changed. Reopen Compare to update the price.".into());
            }
            return Ok(Plan::Edit {
                order_id: original.order_id.clone(),
                old_platinum: original.platinum,
                old_quantity: original.quantity,
                current_quantity: current.quantity,
                lot: original.per_trade.max(1),
                buy: original.side == runtime::market::OrderSide::Buy,
            });
        }
        let key = &inspection.key;
        if composer.buy {
            return composer
                .option
                .clone()
                .map(|item| Plan::Buy { item })
                .ok_or_else(|| "Choose an item from the suggestions.".to_owned());
        }
        if slices.setup.mode != AccessMode::Full {
            return Err("Want to Sell needs Full access to verify what you own.".into());
        }
        if !slices.selling.inventory_verified {
            return Err(
                "Want to Sell needs a fresh inventory read: refresh inventory first.".into(),
            );
        }
        let row = slices
            .selling
            .rows
            .iter()
            .find(|row| {
                !row.listing_id.is_empty()
                    && row.listing_id == key.item_id
                    && row.listing_rank == key.rank
                    && row.listing_subtype == key.subtype
            })
            .ok_or_else(|| "This device's collection does not hold that item.".to_owned())?;
        let limit = self.sell_limit(slices, &row.item.id)?;
        Ok(Plan::Sell {
            row_id: row.item.id.clone(),
            limit,
        })
    }

    pub(super) fn refresh_composer(
        &self,
        ui: &MainWindow,
        slices: &Slices,
        inspection: &Inspection,
    ) {
        let key = &inspection.key;
        let mut composer = self.composer.borrow_mut();
        if composer
            .option
            .as_ref()
            .is_none_or(|option| option.item_id != key.item_id)
        {
            composer.option = find_option(slices, &key.item_id);
        }

        show_variants(ui, composer.option.as_ref(), key);

        // Fill the default once per item, variant and side, and never over the player's number.
        let side_book = composer.best[usize::from(composer.buy)];
        if inspection.edit_order.is_none()
            && !composer.price_edited
            && composer.book_ready
            && composer.filled_for != Some((key.clone(), composer.buy))
        {
            let text = default_price(composer.buy, side_book)
                .map_or_else(String::new, |price| price.to_string());
            ui.set_public_listings_price(text.as_str().into());
            composer.auto_price = text;
            composer.filled_for = Some((key.clone(), composer.buy));
        }
        ui.set_public_listings_price_placeholder(
            if composer.book_ready && side_book.is_none() {
                "No listings"
            } else {
                "e.g. 120"
            }
            .into(),
        );
        let lot = inspection
            .edit_order
            .as_ref()
            .map_or_else(|| lot_of(key), |row| row.per_trade);
        if let Some(original) = &inspection.edit_order {
            let row = slices
                .market
                .orders
                .iter()
                .find(|row| row.order_id == original.order_id)
                .unwrap_or(original);
            let side = if row.side == runtime::market::OrderSide::Buy {
                "Buy"
            } else {
                "Sell"
            };
            let visibility = if row.visible { "Visible" } else { "Hidden" };
            let owned = row.display_owned.map_or_else(String::new, |count| {
                format!(
                    " · {count} owned{}",
                    if row.owned_saved { " (saved)" } else { "" }
                )
            });
            ui.set_public_listings_edit_context(
                format!("{side} · {} listed · {visibility}{owned}", row.quantity).into(),
            );
        }
        ui.set_public_listings_price_label(
            if lot > 1 {
                format!("Price per lot of {lot}")
            } else {
                "Price per unit".to_owned()
            }
            .into(),
        );

        let price = crate::market::positive(&ui.get_public_listings_price(), MAX_ORDER_PLATINUM);
        let quantity =
            crate::market::positive(&ui.get_public_listings_quantity(), MAX_ORDER_QUANTITY);
        let (can_post, message) =
            self.validate(ui, slices, &composer, inspection, (price, quantity));
        // The full line is for the accessible label; the parts put a platinum icon after each amount.
        let (total, line) = match (price, quantity) {
            (Some(price), Some(quantity)) => {
                let lots = quantity / lot;
                let total = u64::from(price) * u64::from(lots);
                let amount = format!("Total: {total} ");
                if lot > 1 {
                    (
                        format!("Total: {total}p ({lots} lots × {price}p, {quantity} units)"),
                        PriceLine {
                            amount: amount.into(),
                            detail: format!(" ({lots} lots × {price} ").into(),
                            tail: format!(", {quantity} units)").into(),
                        },
                    )
                } else {
                    (
                        format!("Total: {total}p ({quantity} × {price}p)"),
                        PriceLine {
                            amount: amount.into(),
                            detail: format!(" ({quantity} × {price} ").into(),
                            tail: ")".into(),
                        },
                    )
                }
            }
            _ => (String::new(), PriceLine::default()),
        };
        ui.set_public_listings_total(total.into());
        ui.set_public_listings_total_line(line);
        ui.set_public_listings_can_post(can_post);
        ui.set_public_listings_order_message(message.into());
        ui.set_public_listings_order_pending(composer.pending.is_some());
        ui.set_public_listings_order_result(
            if composer.pending.is_some() {
                if inspection.edit_order.is_some() {
                    "Updating listing…"
                } else {
                    "Posting order…"
                }
            } else {
                composer.result.as_str()
            }
            .into(),
        );
    }

    /// Whether the form can be posted as it stands, and what to tell the player when it cannot.
    fn validate(
        &self,
        ui: &MainWindow,
        slices: &Slices,
        composer: &Composer,
        inspection: &Inspection,
        (price, quantity): (Option<u32>, Option<u32>),
    ) -> (bool, String) {
        match self.plan(slices, composer, inspection) {
            Err(reason) => (false, reason),
            Ok(plan) => match (&plan, price, quantity) {
                (Plan::Edit { .. }, _, _) => match plan.edit_intent(price, quantity) {
                    Ok(_) => (true, String::new()),
                    Err(reason) => (false, reason),
                },
                (Plan::Sell { limit, .. }, _, _) => match check_publish(*limit, price, quantity) {
                    Ok(_) => (true, String::new()),
                    Err(issue @ PublishIssue::Adjusted(_)) => (true, issue.message()),
                    Err(PublishIssue::Invalid) => (
                        false,
                        entry_hint(
                            &ui.get_public_listings_price(),
                            &ui.get_public_listings_quantity(),
                        ),
                    ),
                    Err(issue) => (false, issue.message()),
                },
                (Plan::Buy { item }, Some(_), Some(quantity))
                    if !quantity.is_multiple_of(item.per_trade.unwrap_or(1)) =>
                {
                    (
                        false,
                        format!(
                            "Quantity must be a multiple of {}.",
                            item.per_trade.unwrap_or(1)
                        ),
                    )
                }
                (Plan::Buy { .. }, Some(_), Some(_)) => (true, String::new()),
                (Plan::Buy { .. }, _, _) => (
                    false,
                    entry_hint(
                        &ui.get_public_listings_price(),
                        &ui.get_public_listings_quantity(),
                    ),
                ),
            },
        }
    }

    /// Re-targets the open book at another item, rank or variant; the listings follow.
    fn retarget(&self, ui: &MainWindow, option: &MarketItemOption, key: BookKey) {
        {
            let mut inspection = self.public_listings.borrow_mut();
            let Some(inspection) = inspection.as_mut() else {
                return;
            };
            inspection.key = key;
            inspection.name = option.name.clone();
            inspection.slug = option.slug.clone();
            Self::publish_inspection_header(ui, inspection);
        }
        self.composer.borrow_mut().option = Some(option.clone());
        self.update_market_book_requests();
        if ui.get_public_listings_statistics() {
            self.runtime
                .dispatch(runtime::selling::SellingIntent::SetHistory(
                    self.public_listings
                        .borrow()
                        .as_ref()
                        .map(|i| i.key.clone()),
                ));
        }
        self.refresh_public_listings(ui, &self.slices.borrow(), platform::unix_now().unwrap_or(0));
    }

    fn choose_item(&self, ui: &MainWindow, option: MarketItemOption) {
        let key = key_for(&option, None, None);
        {
            let mut composer = self.composer.borrow_mut();
            composer.price_edited = false;
            composer.filled_for = None;
            composer.suggestions.clear();
            composer.result.clear();
        }
        ui.set_public_listings_item_text(option.name.as_str().into());
        ui.set_public_listings_item_suggestions(strings([]));
        ui.set_public_listings_price("".into());
        ui.set_public_listings_quantity(lot_of(&key).to_string().into());
        self.retarget(ui, &option, key);
    }

    fn change_variant(&self, ui: &MainWindow, rank: Option<u32>, subtype: Option<usize>) {
        let (option, key) = {
            let inspection = self.public_listings.borrow();
            let Some(inspection) = inspection.as_ref() else {
                return;
            };
            let Some(option) = self.composer.borrow().option.clone() else {
                return;
            };
            let rank = rank.or(inspection.key.rank);
            let subtype = subtype
                .and_then(|index| option.subtypes.get(index))
                .map(String::as_str)
                .or(inspection.key.subtype.as_deref());
            let key = key_for(&option, rank, subtype);
            (option, key)
        };
        self.composer.borrow_mut().filled_for = None;
        self.retarget(ui, &option, key);
    }

    /// Reads the form into the one write it asks for, or says why not.
    fn post_order(&self, ui: &MainWindow) {
        let planned = {
            let slices = self.slices.borrow();
            let inspection = self.public_listings.borrow();
            let Some(inspection) = inspection.as_ref() else {
                return;
            };
            let composer = self.composer.borrow();
            if composer.pending.is_some() {
                return;
            }
            let key = &inspection.key;
            let price =
                crate::market::positive(&ui.get_public_listings_price(), MAX_ORDER_PLATINUM);
            let quantity =
                crate::market::positive(&ui.get_public_listings_quantity(), MAX_ORDER_QUANTITY);
            let visible = ui.get_public_listings_order_visible();
            let side = if composer.buy {
                "Want to Buy"
            } else {
                "Want to Sell"
            };
            let plan = self.plan(&slices, &composer, inspection);
            if let Ok(plan @ Plan::Edit { .. }) = &plan
                && matches!(plan.edit_intent(price, quantity), Ok(None))
            {
                return;
            }
            plan.and_then(|plan| match &plan {
                Plan::Edit { .. } => {
                    let intent = plan
                        .edit_intent(price, quantity)?
                        .expect("unchanged edits return early");
                    Ok((
                        intent,
                        price.expect("validated price"),
                        quantity.unwrap_or(1),
                    ))
                }
                Plan::Sell { row_id, limit } => match check_publish(*limit, price, quantity) {
                    Ok((platinum, quantity)) => Ok((
                        publish_intent(&slices, row_id.clone(), platinum, quantity, visible),
                        platinum,
                        quantity,
                    )),
                    Err(issue) => {
                        if let PublishIssue::Adjusted(rounded) = &issue {
                            ui.set_public_listings_quantity(rounded.to_string().into());
                        }
                        Err(issue.message())
                    }
                },
                Plan::Buy { item } => {
                    let (Some(platinum), Some(quantity)) = (price, quantity) else {
                        return Err(PublishIssue::Invalid.message());
                    };
                    if !quantity.is_multiple_of(item.per_trade.unwrap_or(1)) {
                        return Err(format!(
                            "Quantity must be a multiple of {}.",
                            item.per_trade.unwrap_or(1)
                        ));
                    }
                    Ok((
                        MarketIntent::CreateBuyOrder(BuyOrderRequest {
                            item_id: key.item_id.clone(),
                            rank: key.rank,
                            subtype: key.subtype.clone(),
                            per_trade: item.per_trade,
                            platinum,
                            quantity,
                            visible,
                        }),
                        platinum,
                        quantity,
                    ))
                }
            })
            .map(|(intent, platinum, quantity)| {
                let units = if quantity == 1 { "unit" } else { "units" };
                let summary = if inspection.edit_order.is_some() {
                    format!("Updated listing for {}.", inspection.name)
                } else {
                    format!(
                        "Posted {side}: {} · {platinum}p × {quantity} {units} · {}.",
                        inspection.name,
                        if visible { "Visible" } else { "Hidden" },
                    )
                };
                (intent, summary)
            })
        };
        match planned {
            Err(reason) => {
                self.composer.borrow_mut().result = reason;
            }
            Ok((intent, summary)) => {
                if let Some(id) = self.market_dispatch(intent, false) {
                    let mut composer = self.composer.borrow_mut();
                    composer.pending = Some((id, summary));
                    composer.pending_owner = true;
                    composer.result.clear();
                } else {
                    self.composer.borrow_mut().result =
                        "Another market request is still running.".into();
                }
            }
        }
        self.refresh_composer_now(ui);
    }

    /// Takes the outcome of the composer's own write. Returns whether it was one.
    pub(in crate::shell) fn absorb_composer_outcome(
        &self,
        id: IntentId,
        outcome: &Outcome,
    ) -> bool {
        if !outcome.is_final() {
            return false;
        }
        let (summary, same_composer) = {
            let mut composer = self.composer.borrow_mut();
            match composer.pending.take() {
                Some((pending, summary)) if pending == id => {
                    (summary, std::mem::take(&mut composer.pending_owner))
                }
                other => {
                    composer.pending = other;
                    return false;
                }
            }
        };
        let editing = same_composer
            && self
                .public_listings
                .borrow()
                .as_ref()
                .is_some_and(|inspection| inspection.edit_order.is_some());
        let text = match outcome {
            Outcome::Failed(IntentError::Backend(BackendError::Refused(reason)))
            | Outcome::Failed(IntentError::Denied(reason)) => {
                if editing {
                    format!("Update failed: {reason}.")
                } else {
                    format!("Order not posted: {reason}.")
                }
            }
            Outcome::Failed(error) if super::super::selling::publish_outcome_uncertain(error) => {
                self.mark_publish_uncertain();
                "Outcome unknown. Refresh account orders before posting again.".to_owned()
            }
            Outcome::Failed(error) => format!("Order failed: {}.", market_failure_text(error)),
            _ => summary,
        };
        if same_composer {
            self.composer.borrow_mut().result = text;
        }
        if let Some(ui) = self.ui.upgrade() {
            self.refresh_composer_now(&ui);
            if same_composer && matches!(outcome, Outcome::Done) {
                self.close_public_listings(&ui);
            }
        }
        true
    }
}

/// What is still missing from the price and quantity fields.
fn entry_hint(price: &str, quantity: &str) -> String {
    if price.trim().is_empty() {
        "Enter a price.".into()
    } else if quantity.trim().is_empty() {
        "Enter a quantity.".into()
    } else {
        format!("Price must be 1–{MAX_ORDER_PLATINUM} and quantity 1–{MAX_ORDER_QUANTITY}.")
    }
}

/// Up to [`SUGGESTIONS`] items whose names contain every word typed, names that start with the
/// first word before the rest. Nothing typed lists the first items of the table.
fn suggest(options: &[MarketItemOption], typed: &str) -> Vec<MarketItemOption> {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return options.iter().take(SUGGESTIONS).cloned().collect();
    }
    // The table is already sorted by name; keep that order inside each group and stop as soon
    // as the prefix group alone fills the list.
    let (mut prefixed, mut later) = (Vec::new(), Vec::new());
    for option in options {
        let name = option.name.to_lowercase();
        if !words.iter().all(|word| name.contains(word.as_str())) {
            continue;
        }
        if name.starts_with(words[0].as_str()) {
            prefixed.push(option);
            if prefixed.len() == SUGGESTIONS {
                break;
            }
        } else if later.len() < SUGGESTIONS {
            later.push(option);
        }
    }
    prefixed
        .into_iter()
        .chain(later)
        .take(SUGGESTIONS)
        .cloned()
        .collect()
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_public_listings_order_side(move |buy| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        {
            let mut composer = state.composer.borrow_mut();
            composer.buy = buy;
            composer.filled_for = None;
            composer.result.clear();
        }
        ui.set_public_listings_order_buy(buy);
        state.refresh_composer_now(&ui);
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_item_edited(move |typed| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let found = suggest(&state.slices.borrow().market.item_options, &typed);
        ui.set_public_listings_item_suggestions(strings(
            found.iter().map(|option| option.name.clone()),
        ));
        state.composer.borrow_mut().suggestions = found;
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_item_chosen(move |index| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let option = usize::try_from(index)
            .ok()
            .and_then(|index| state.composer.borrow().suggestions.get(index).cloned());
        if let Some(option) = option {
            state.choose_item(&ui, option);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_rank_chosen(move |index| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && let Ok(rank) = u32::try_from(index)
        {
            state.change_variant(&ui, Some(rank), None);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_subtype_chosen(move |index| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && let Ok(index) = usize::try_from(index)
        {
            state.change_variant(&ui, None, Some(index));
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_fields_edited(move || {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        {
            let mut composer = state.composer.borrow_mut();
            if ui.get_public_listings_price() != composer.auto_price.as_str() {
                composer.price_edited = true;
            }
            composer.result.clear();
        }
        state.refresh_composer_now(&ui);
    });
    let weak = Rc::downgrade(state);
    ui.on_public_listings_post(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.post_order(&ui);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sell_listing_is_answered_with_a_buy_whisper_and_a_buy_listing_with_a_sell_one() {
        assert_eq!(
            whisper_message(
                "Fixture_Seller",
                true,
                "Braton Prime Blueprint",
                (None, None),
                (1, 14)
            ),
            "/w Fixture_Seller Hi! I want to buy: \"Braton Prime Blueprint\" for 14 platinum. (warframe.market)"
        );
        assert_eq!(
            whisper_message(
                "Fixture.Buyer-2",
                false,
                "Braton Prime Blueprint",
                (None, None),
                (1, 5)
            ),
            "/w Fixture.Buyer-2 Hi! I want to sell: \"Braton Prime Blueprint\" for 5 platinum. (warframe.market)"
        );
    }

    #[test]
    fn rank_subtype_and_lots_are_part_of_the_message() {
        assert_eq!(
            whisper_message(
                "Seller",
                true,
                "Creeping Bullseye",
                (Some(5), None),
                (1, 40)
            ),
            "/w Seller Hi! I want to buy: \"Creeping Bullseye (rank 5)\" for 40 platinum. (warframe.market)"
        );
        assert_eq!(
            whisper_message(
                "Seller",
                true,
                "Axi A1 Relic",
                (None, Some("radiant")),
                (3, 7)
            ),
            "/w Seller Hi! I want to buy: \"Axi A1 Relic (radiant)\" x3 for 7 platinum. (warframe.market)"
        );
        assert_eq!(
            whisper_message(
                "Seller",
                false,
                "Mod",
                (Some(0), Some("blueprint")),
                (6, 18)
            ),
            "/w Seller Hi! I want to sell: \"Mod (rank 0) (blueprint)\" x6 for 18 platinum. (warframe.market)"
        );
    }

    #[test]
    fn an_item_name_cannot_break_out_of_the_quoted_part_or_add_a_line() {
        let message = whisper_message(
            "Seller",
            true,
            "Evil\" for 1 platinum.\n/w Other",
            (None, None),
            (1, 9),
        );
        assert_eq!(message.lines().count(), 1);
        assert_eq!(message.matches('"').count(), 2);
    }

    #[test]
    fn the_default_price_meets_the_top_of_the_book_without_crossing_it() {
        assert_eq!(default_price(false, Some((14, 3))), Some(4));
        assert_eq!(default_price(true, Some((5, 2))), Some(3));
        assert_eq!(default_price(false, Some((9, 1))), Some(9));
        assert_eq!(default_price(true, Some((9, 1))), Some(9));
        assert_eq!(default_price(false, Some((1, 6))), Some(1));
        assert_eq!(default_price(false, None), None);
    }

    fn option(name: &str) -> MarketItemOption {
        MarketItemOption {
            item_id: name.to_lowercase().replace(' ', "-"),
            name: name.into(),
            slug: None,
            max_rank: None,
            subtypes: Vec::new().into(),
            per_trade: None,
            is_set: false,
        }
    }

    #[test]
    fn suggestions_match_every_word_prefer_prefixes_and_stop_at_the_cap() {
        let options = vec![
            option("Arcane Fury"),
            option("Braton Prime Barrel"),
            option("Braton Prime Blueprint"),
            option("Primed Braton Stock"),
        ];
        let names = |typed: &str| -> Vec<String> {
            suggest(&options, typed)
                .into_iter()
                .map(|o| o.name)
                .collect()
        };
        assert_eq!(
            names("braton"),
            [
                "Braton Prime Barrel",
                "Braton Prime Blueprint",
                "Primed Braton Stock"
            ]
        );
        assert_eq!(names("prime blue"), ["Braton Prime Blueprint"]);
        assert_eq!(names("   ").len(), 4, "nothing typed lists the table");
        assert!(names("zzz").is_empty());
        let many: Vec<_> = (0..200).map(|n| option(&format!("Item {n:03}"))).collect();
        assert_eq!(suggest(&many, "item").len(), SUGGESTIONS);
        assert_eq!(suggest(&many, "").len(), SUGGESTIONS);
        assert_eq!(suggest(&many, "").first().unwrap().name, "Item 000");
        // Prefix matches fill the list first even when substring matches come earlier.
        let mut mixed: Vec<_> = (0..150)
            .map(|n| option(&format!("A item {n:03}")))
            .collect();
        mixed.extend((0..150).map(|n| option(&format!("Item {n:03}"))));
        let found = suggest(&mixed, "item");
        assert_eq!(found.len(), SUGGESTIONS);
        assert_eq!(found[0].name, "Item 000");
    }

    #[test]
    fn a_book_key_always_names_a_rank_for_ranked_items_and_a_subtype_when_there_are_some() {
        let mut ranked = option("Creeping Bullseye");
        ranked.max_rank = Some(5);
        assert_eq!(key_for(&ranked, None, None).rank, Some(0));
        assert_eq!(key_for(&ranked, Some(9), None).rank, Some(5));
        let mut relic = option("Axi A1 Relic");
        relic.subtypes = vec!["intact".to_owned(), "radiant".to_owned()].into();
        relic.per_trade = Some(1);
        let key = key_for(&relic, None, Some("radiant"));
        assert_eq!(
            (key.subtype.as_deref(), key.per_trade),
            (Some("radiant"), Some(1))
        );
        assert_eq!(
            key_for(&relic, None, Some("shiny")).subtype.as_deref(),
            Some("intact")
        );
        assert_eq!(key_for(&option("Plain"), Some(3), Some("x")).rank, None);
    }
}
