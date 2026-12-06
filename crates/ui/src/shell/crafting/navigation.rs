//! Moving between a Foundry recipe and Relics Browse, and back.
use std::rc::Rc;

use slint::Model;

use crate::MainWindow;
use crate::shell::State;
use crate::view::Page;

impl State {
    /// Tell Relics Browse whether its back button returns to a Foundry recipe.
    pub(in crate::shell) fn sync_return_origin(&self, ui: &MainWindow) {
        ui.set_relic_foundry_return_available(self.crafting.borrow().return_pending());
    }

    /// Reopen the recipe, its relic list and its scroll offset.
    fn return_to_foundry(&self, ui: &MainWindow) {
        if !self.crafting.borrow_mut().finish_return() {
            return;
        }
        self.mastery_helper.relic_target.borrow_mut().take();
        self.sync_return_origin(ui);
        ui.set_page(Page::Foundry.index() as i32);
        ui.invoke_page_changed(Page::Foundry.index() as i32);
    }

    fn browse_from_foundry(&self, ui: &MainWindow, search: &str, target: Option<(String, String)>) {
        self.crafting.borrow_mut().begin_return();
        *self.mastery_helper.relic_target.borrow_mut() = target;
        *self.relic_browser_search.borrow_mut() = search.to_owned();
        if !search.is_empty() {
            // The part may drop from relics the player does not own.
            self.relic_browser_owned_choice.set(Some(false));
        }
        ui.set_relic_browse_search_pending(false);
        self.relic_browser_page.set(0);
        ui.set_relic_browse_scroll_revision(ui.get_relic_browse_scroll_revision().wrapping_add(1));
        ui.set_relic_view(0);
        self.sync_return_origin(ui);
        ui.set_page(Page::Relics.index() as i32);
        ui.invoke_page_changed(Page::Relics.index() as i32);
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_craft_route_toggle(move |id| {
        if let Some(state) = weak.upgrade() {
            state.crafting.borrow_mut().toggle_routes(id.as_str());
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_craft_open_relic(move |path, name| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let valid = ui.get_craft_tree().iter().any(|line| {
            line.kind == 1 && line.action == 2 && line.route_path == path && line.name == name
        });
        if valid {
            state.browse_from_foundry(&ui, "", Some((path.to_string(), name.to_string())));
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_craft_find_relic(move |search| {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let valid = ui.get_craft_tree().iter().any(|line| {
            line.kind == 2 && line.action == 3 && line.route_path == search && !search.is_empty()
        });
        if valid {
            state.browse_from_foundry(&ui, search.as_str(), None);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_return(move || {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        if state.crafting.borrow().return_pending() {
            state.return_to_foundry(&ui);
        } else {
            state.return_to_mastery_helper(&ui);
        }
    });
}
