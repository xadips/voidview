use super::*;

pub(in crate::shell) fn wire(ui: &MainWindow, state: &Rc<State>) {
    ui.on_selling_recipe_matches(recipe_matches);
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
}

fn recipe_matches(
    recipes: slint::ModelRc<slint::SharedString>,
    search: slint::SharedString,
) -> bool {
    let search = search.to_lowercase();
    recipes
        .iter()
        .any(|recipe| recipe.to_lowercase().contains(&search))
}
