use super::*;

pub(in crate::shell) fn wire(ui: &MainWindow, state: &Rc<State>) {
    state.inventory.borrow().publish_controls(ui);
    wire_inventory(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_selling_category_changed(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.selling_page.set(1);
            ui.set_selling_scroll_offset(0.0);
            state.refresh(&ui, &[]);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_search(move |text| {
        if let Some(s) = weak.upgrade() {
            s.edit_selling_query(|q| q.search = text.to_string());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_duplicate(move |i| {
        if let Some(s) = weak.upgrade() {
            s.edit_selling_query(|q| q.duplicates_only = i);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_sort(move |i| {
        if let Some(s) = weak.upgrade() {
            s.inventory.borrow_mut().sort = i32::from(i);
            s.edit_selling_query(|q| q.highest_platinum = i);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_rank(move |i| {
        if let Some(s) = weak.upgrade() {
            s.edit_selling_query(|q| q.rank = u32::try_from(i).ok());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_clear_rank(move || {
        if let Some(s) = weak.upgrade() {
            s.edit_selling_query(|q| q.rank = None);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_price(move |i| {
        if let Some(s) = weak.upgrade()
            && let Ok(price) = u32::try_from(i)
            && runtime::collection::MIN_PRICE_STEPS.contains(&price)
        {
            s.edit_selling_query(|q| q.min_platinum = price);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_equipped(move |i| {
        if let Some(s) = weak.upgrade() {
            s.edit_selling_query(|q| {
                q.equipped = match i {
                    EquippedFilter::Equipped => Equipped::Equipped,
                    EquippedFilter::Unequipped => Equipped::Unequipped,
                    EquippedFilter::Any => Equipped::Any,
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_clear_filters(move || {
        if let Some(s) = weak.upgrade() {
            s.inventory.borrow_mut().chips = [0; 11];
            if let Some(ui) = s.ui.upgrade() {
                s.inventory.borrow().publish_controls(&ui);
            }
            s.edit_selling_query(|q| {
                q.rank = None;
                q.min_platinum = 0;
                q.equipped = Equipped::Any;
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_previous(move || {
        if let Some(s) = weak.upgrade() {
            s.selling_page
                .set(s.selling_page.get().saturating_sub(1).max(1));
            if let Some(ui) = s.ui.upgrade() {
                ui.set_selling_scroll_offset(0.0);
                s.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_next(move || {
        if let Some(s) = weak.upgrade() {
            s.selling_page.set(s.selling_page.get().saturating_add(1));
            if let Some(ui) = s.ui.upgrade() {
                ui.set_selling_scroll_offset(0.0);
                s.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_refresh(move || {
        if let Some(s) = weak.upgrade() {
            s.runtime.dispatch(SellingIntent::RefreshListings);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_inventory(move || {
        if let Some(s) = weak.upgrade() {
            s.runtime.dispatch(CollectionIntent::RefreshInventory);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_retry_sets(move || {
        if let Some(s) = weak.upgrade() {
            s.runtime.dispatch(SellingIntent::RetrySetDetails);
        }
    });
}

fn wire_inventory(ui: &MainWindow, state: &Rc<State>) {
    fn update(state: &State, ui: &MainWindow, reset_page: bool) {
        if reset_page {
            state.selling_page.set(1);
            ui.set_selling_scroll_offset(0.0);
        }
        state.refresh(ui, &[]);
    }
    let weak = Rc::downgrade(state);
    ui.on_selling_inventory_filter(move |group, value| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let Ok(group) = usize::try_from(group) else {
            return;
        };
        let mut inventory = state.inventory.borrow_mut();
        let Some(chip) = inventory.chips.get_mut(group) else {
            return;
        };
        *chip = if *chip == value { 0 } else { value };
        drop(inventory);
        update(&state, &ui, true);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_set_sort(move |choice| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        if (0..=6).contains(&choice) {
            state.inventory.borrow_mut().sort = choice;
            update(&state, &ui, true);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_reverse_sort(move || {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let mut inventory = state.inventory.borrow_mut();
        inventory.reverse = !inventory.reverse;
        drop(inventory);
        update(&state, &ui, true);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_favorite(move |id| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let Some(card) = ui.get_selling_rows().iter().find(|card| card.id == id) else {
            return;
        };
        let id = card.favorite_key.to_string();
        let mut inventory = state.inventory.borrow_mut();
        let removed = inventory.favorites.remove(&id);
        if !removed {
            inventory.favorites.insert(id.clone());
        }
        if let Err(error) = inventory.save_favorites(state.paths.as_ref()) {
            if removed {
                inventory.favorites.insert(id);
            } else {
                inventory.favorites.remove(&id);
            }
            ui.set_footer_left(format!("Unable to save favorite: {error}").into());
        }
        drop(inventory);
        update(&state, &ui, false);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_recipe(move |index| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let mut inventory = state.inventory.borrow_mut();
        let Some(id) = inventory
            .evidence
            .recipes
            .get(index)
            .map(|recipe| recipe.id.clone())
        else {
            return;
        };
        if !inventory.recipes.remove(&id) {
            inventory.recipes.insert(id);
        }
        // A changed selection is a new preview and needs to be applied explicitly.
        inventory.crafting = false;
        inventory.evidence_epochs = None;
        drop(inventory);
        update(&state, &ui, true);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_set_crafting(move |enabled| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let mut inventory = state.inventory.borrow_mut();
        inventory.crafting = enabled && !inventory.recipes.is_empty();
        drop(inventory);
        update(&state, &ui, true);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_viewport_changed(move || {
        if let Some(state) = weak.upgrade() {
            state.invalidate_artwork();
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_retry_orders(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && State::inventory_active(&ui)
            && state.slices.borrow().market.link == LinkState::Linked
        {
            state.request_inventory_orders(&mut state.inventory.borrow_mut());
            state.refresh(&ui, &[]);
        }
    });
    wire_trade(ui, state);
}

fn wire_trade(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_selling_trade(move |id| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        if id.is_empty()
            || state.inventory.borrow().pending_trade.is_some()
            || !ui.get_selling_rows().iter().any(|row| row.id == id)
        {
            return;
        }
        let changed = {
            let mut inventory = state.inventory.borrow_mut();
            if inventory.trade == id.as_str() {
                false
            } else {
                inventory.trade = id.to_string();
                inventory.published_trade = None;
                true
            }
        };
        if changed {
            ui.set_selling_trade_id(id);
            ui.set_selling_trade_composing(false);
            ui.set_selling_trade_price("".into());
            ui.set_selling_trade_quantity("".into());
            ui.set_selling_trade_visible(true);
            ui.set_selling_trade_validation("".into());
            ui.set_selling_trade_feedback("".into());
        }
        state.refresh(&ui, &[]);
        let order = {
            let inventory = state.inventory.borrow();
            (inventory.trade_orders.len() == 1).then(|| inventory.trade_orders[0].clone())
        };
        if let Some(order) = order {
            ui.set_market_show_orders(true);
            ui.invoke_market_select_order(order.into());
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_close(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            let mut inventory = state.inventory.borrow_mut();
            if inventory.pending_trade.is_none() {
                inventory.trade.clear();
                inventory.published_trade = None;
                ui.set_selling_trade_composing(false);
                ui.set_selling_trade_id("".into());
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_begin(move || {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let mut inventory = state.inventory.borrow_mut();
        if inventory.trade.is_empty()
            || inventory.pending_trade.is_some()
            || inventory.needs_reconciliation
            || state.market_request_pending()
        {
            return;
        }
        let (lot, available) = inventory_publish_limit(&state.slices.borrow(), &inventory);
        if available < lot {
            return;
        }
        inventory.published_trade = None;
        ui.set_selling_trade_complete(false);
        ui.set_selling_trade_created_order(-1);
        ui.set_selling_trade_price("".into());
        ui.set_selling_trade_quantity(lot.to_string().into());
        ui.set_selling_trade_visible(true);
        ui.set_selling_trade_validation("".into());
        ui.set_selling_trade_feedback("".into());
        ui.set_selling_trade_composing(true);
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_cancel(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && state.inventory.borrow().pending_trade.is_none()
        {
            ui.set_selling_trade_composing(false);
            ui.set_selling_trade_validation("".into());
            ui.set_selling_trade_feedback("".into());
        }
    });
    wire_trade_inspection(ui, state);
    wire_trade_submit(ui, state);
}

fn wire_trade_inspection(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_quote(move |buy| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let inspection = {
            let slices = state.slices.borrow();
            let inventory = state.inventory.borrow();
            if let Some(row) = slices
                .selling
                .rows
                .iter()
                .find(|row| row.item.id == inventory.trade)
            {
                crate::selling::inventory::key(row)
                    .map(|key| (key, row.item.name.clone(), row.listing_slug.clone()))
            } else {
                slices
                    .market
                    .orders
                    .iter()
                    .find(|order| {
                        order.row_id.as_deref() == Some(inventory.trade.as_str())
                            && order.status == runtime::market::OrderStatus::Missing
                    })
                    .map(|order| {
                        (
                            runtime::mastery_prices::BookKey {
                                item_id: order.item_id.clone(),
                                rank: order.rank,
                                subtype: order.subtype.clone(),
                                per_trade: order.listing_per_trade,
                            },
                            order.name.clone().unwrap_or_default(),
                            order.listing_slug.clone(),
                        )
                    })
            }
        };
        if let Some((key, name, slug)) = inspection {
            state.open_inventory_book(&ui, key, name, slug, buy);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_edit(move |index| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let id = state.inventory.borrow().trade_orders.get(index).cloned();
        if let Some(id) = id {
            ui.set_market_show_orders(true);
            ui.invoke_market_select_order(id.into());
        }
    });
}

fn wire_trade_submit(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_selling_trade_submit(move || {
        use runtime::market::{MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY};
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        if !State::inventory_active(&ui)
            || state.market_request_pending()
            || !ui.get_selling_trade_composing()
            || !ui.get_selling_trade_can_create()
        {
            return;
        }
        let inventory = state.inventory.borrow();
        if inventory.pending_trade.is_some()
            || inventory.needs_reconciliation
            || inventory.published_trade.is_some()
        {
            return;
        }
        let (lot, allowed) = inventory_publish_limit(&state.slices.borrow(), &inventory);
        let price = crate::market::positive(&ui.get_selling_trade_price(), MAX_ORDER_PLATINUM);
        let quantity =
            crate::market::positive(&ui.get_selling_trade_quantity(), MAX_ORDER_QUANTITY);
        let (Some(platinum), Some(quantity)) = (price, quantity) else {
            ui.set_selling_trade_validation(
                "Enter a positive price and quantity within market limits.".into(),
            );
            return;
        };
        let rounded = quantity / lot * lot;
        if rounded == 0 || rounded > allowed {
            ui.set_selling_trade_validation(
                format!("Up to {allowed} verified units can be listed in lots of {lot}.").into(),
            );
            return;
        }
        if rounded != quantity {
            ui.set_selling_trade_quantity(rounded.to_string().into());
            ui.set_selling_trade_validation(
                format!("Adjusted to {rounded} units. Review the lot and publish again.").into(),
            );
            return;
        }
        ui.set_selling_trade_validation("".into());
        let row_id = inventory.trade.clone();
        let visible = ui.get_selling_trade_visible();
        let submission = TradeSubmission {
            row_id: row_id.clone(),
            name: ui.get_selling_trade_name().to_string(),
            price: platinum,
            quantity: rounded,
            visible,
            prior_orders: inventory.trade_orders.clone(),
        };
        drop(inventory);
        let create_set = state
            .slices
            .borrow()
            .market
            .listable_sets
            .iter()
            .any(|set| set.row_id == row_id);
        let intent = if create_set {
            MarketIntent::CreateSetOrder {
                row_id,
                platinum,
                quantity: rounded,
                visible,
            }
        } else {
            MarketIntent::CreateOrder {
                row_id,
                platinum,
                quantity: rounded,
                visible,
            }
        };
        if let Some(id) = state.market_dispatch(intent, false) {
            state.inventory.borrow_mut().pending_trade = Some((id, submission));
            ui.set_selling_trade_pending(true);
            ui.set_selling_trade_feedback("Publishing sell order…".into());
        }
    });
}
