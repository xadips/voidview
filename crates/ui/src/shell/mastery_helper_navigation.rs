//! Cross-page navigation from the Mastery Helper.
use super::State;
use crate::MainWindow;
use slint::Model;
use std::rc::Rc;

pub(super) fn refresh_for_user(state: &State, ui: &MainWindow) {
    ui.set_mastery_helper_scroll_offset(0.0);
    state.mastery_helper.return_item.borrow_mut().take();
    state.refresh(ui, &[]);
}

impl State {
    pub(in crate::shell) fn return_to_mastery_helper(&self, ui: &MainWindow) {
        ui.set_mastery_helper_return_available(false);
        self.mastery_helper.relic_target.borrow_mut().take();
        self.mastery_helper.restore_expansion(ui);
        ui.set_mastery_helper_restore_list_focus(true);
        ui.set_mastery_helper_open(true);
        ui.set_page(crate::view::Page::Collection.index() as i32);
        ui.invoke_page_changed(crate::view::Page::Collection.index() as i32);
    }
}

pub(super) fn wire_filters(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_set_filter(move |filter| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.mastery_helper.filter.set(filter.clamp(0, 4));
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_set_view(move |value| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.mastery_helper.view.set(value.clamp(0, 2));
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_set_category(move |value| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.mastery_helper.category.set(value.clamp(0, 4));
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_set_progress(move |value| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.mastery_helper.progress.set(value.clamp(0, 3));
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_set_sort(move |value| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.mastery_helper.sort.set(value.clamp(0, 3));
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_search(move |value| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            *state.mastery_helper.search.borrow_mut() = value.to_string();
            state.mastery_helper.page.set(0);
            refresh_for_user(&state, &ui);
        }
    });
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_routes_open(move |item, part, open| {
        if let Some(state) = weak.upgrade() {
            let key = (item.to_string(), part.to_string());
            let mut paths = state.mastery_helper.open_routes.borrow_mut();
            if open {
                paths.insert(key);
            } else {
                paths.remove(&key);
            }
            drop(paths);
            state.invalidate_artwork();
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_open_relic(move |item, path, name| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let valid = ui.get_mastery_helper_rows().iter().any(|card| {
            card.path == item
                && card.parts.iter().any(|part| {
                    part.routes
                        .iter()
                        .any(|route| route.path == path && route.name == name && route.navigable)
                })
        });
        if !valid {
            return;
        }
        *state.mastery_helper.return_item.borrow_mut() = Some(item.to_string());
        *state.mastery_helper.relic_target.borrow_mut() =
            Some((path.to_string(), name.to_string()));
        *state.relic_browser_search.borrow_mut() = String::new();
        state.relic_browser_page.set(0);
        ui.set_relic_browse_scroll_revision(ui.get_relic_browse_scroll_revision().wrapping_add(1));
        ui.set_relic_view(0);
        state
            .mastery_helper
            .return_destination
            .set(crate::view::Page::Relics.index() as i32);
        ui.set_mastery_helper_return_available(true);
        ui.set_page(crate::view::Page::Relics.index() as i32);
        ui.invoke_page_changed(crate::view::Page::Relics.index() as i32);
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_open_foundry(move |path| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let Some(card) = ui
            .get_mastery_helper_rows()
            .iter()
            .find(|card| card.path == path && card.has_recipe)
        else {
            return;
        };
        *state.mastery_helper.return_item.borrow_mut() = Some(path.to_string());
        state
            .mastery_helper
            .return_destination
            .set(crate::view::Page::Foundry.index() as i32);
        ui.set_mastery_helper_return_available(true);
        ui.set_page(crate::view::Page::Foundry.index() as i32);
        ui.invoke_page_changed(crate::view::Page::Foundry.index() as i32);
        state
            .crafting
            .borrow_mut()
            .open_external(path.as_str(), card.name.as_str());
        state.refresh(&ui, &[]);
    });
    let weak = Rc::downgrade(state);
    ui.on_mastery_helper_return(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.return_to_mastery_helper(&ui);
        }
    });
}
