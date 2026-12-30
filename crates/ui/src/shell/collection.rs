use std::rc::Rc;
use std::time::{Duration, Instant};

use runtime::collection::{CollectionIntent, CollectionQuery, MasteryFilter, Ownership};
use runtime::{IntentId, Outcome, SliceId, Slices};
use slint::Model;

use super::State;
use crate::collection::CATEGORIES;
use crate::view::{Page, ViewContext};
use crate::{MainWindow, MasteryAction, MasterySelection, OwnershipFilter};

fn checklist_query(mut query: CollectionQuery) -> CollectionQuery {
    query.catalogue = true;
    query.normalized()
}

impl State {
    pub(super) fn invalidate_artwork(&self) {
        // Defer model updates until after any Slint property callbacks and layout.
        self.schedule_artwork(Duration::from_millis(1));
    }

    fn schedule_artwork(&self, delay: Duration) {
        let ui = self.ui.clone();
        self.artwork_timer
            .start(slint::TimerMode::SingleShot, delay, move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_artwork_ready();
                }
            });
    }

    pub(super) fn refresh_artwork(&self) {
        self.artwork_timer.stop();
        if let Some(ui) = self.ui.upgrade()
            && let Some(delay) = self.tick_artwork(&ui)
        {
            // Setting a model can synchronously invalidate layout. Keep that
            // earlier deadline when it already scheduled another pass.
            if !self.artwork_timer.running() {
                self.schedule_artwork(delay);
            }
        }
    }

    fn tick_artwork(&self, ui: &MainWindow) -> Option<Duration> {
        let relic_browse = ui.get_page() == Page::Relics.index() as i32 && ui.get_relic_view() == 0;
        let mut more_artwork = false;
        self.collection.borrow_mut().initialize_loader();
        if ui.get_page() == Page::Collection.index() as i32
            || ui.get_page() == Page::Foundry.index() as i32
        {
            let mut view = self.collection.borrow_mut();
            let (width, height, offset) = self.collection_geometry.get();
            view.geometry(width, height, offset);
            if ui.get_page() == Page::Collection.index() as i32 && ui.get_mastery_helper_open() {
                view.set_extra_warm(Vec::new());
                more_artwork = self.tick_mastery_art(ui, &mut view);
            } else if ui.get_page() == Page::Foundry.index() as i32 {
                self.crafting.borrow_mut().tick_art(ui, &mut view);
            } else {
                view.set_extra_art(Vec::new(), false);
                view.set_extra_warm(Vec::new());
                view.tick(ui);
            }
            view.set_relic_wanted(Default::default());
            view.tick_warm();
        } else if ui.get_page() == Page::Market.index() as i32 && !ui.get_market_account_open() {
            let mut view = self.collection.borrow_mut();
            more_artwork = if ui.get_market_show_orders() || ui.get_market_show_buy() {
                let pending = self.tick_market_order_art(ui, &mut view);
                view.pause_warm();
                pending
            } else {
                self.tick_inventory_art(ui, &mut view)
            };
        } else if ui.get_page() == Page::Data.index() as i32 {
            more_artwork = self.tick_data_art(ui);
        } else if relic_browse {
            let mut view = self.collection.borrow_mut();
            self.relic_browser.borrow_mut().tick(ui, &mut view, true);
            view.pause_warm();
        } else if ui.get_page() == Page::Timers.index() as i32 {
            if let Some(data) = self.pages.row_data(Page::Timers.index()) {
                self.circuit_art(&data);
            }
            self.collection.borrow_mut().tick_warm();
        } else {
            let mut view = self.collection.borrow_mut();
            view.set_relic_wanted(Default::default());
            view.tick_warm();
        }
        let startup_pending = self.tick_startup_background();
        self.collection.borrow().artwork_delay(
            Instant::now(),
            !relic_browse,
            more_artwork || startup_pending,
        )
    }

    pub(super) fn pump_collection(&self, outcomes: &[(IntentId, Outcome)], missed: u64) {
        if outcomes
            .iter()
            .any(|(id, result)| Some(*id) == self.collection_pending.get() && result.is_final())
        {
            self.collection_pending.set(None);
            *self.collection_query.borrow_mut() = self.slices.borrow().collection.query.clone();
        } else if missed > 0 && self.collection_pending.get().is_some() {
            // Reissue the latest desired query: a missed outcome might belong to it, or to
            // an older request while this one is still queued.
            let query = self.collection_query.borrow().clone();
            self.send_collection_query(query);
        }
        // A newer catalogue adds artwork; restart the background archive for it.
        if self.tick_catalogue_art() {
            self.invalidate_artwork();
        }
        // Hidden ownership filters must not reappear after a policy or inventory change.
        let slice = self.slices.borrow().collection.clone();
        let mut query = self.collection_query.borrow().clone();
        let mut reset = false;
        if !crate::collection::checklist_available(&slice) && query.ownership != Ownership::All {
            query.ownership = Ownership::All;
            reset = true;
        }
        if !crate::collection::checklist_available(&slice) && query.mastery != MasteryFilter::All {
            query.mastery = MasteryFilter::All;
            reset = true;
        }
        if reset {
            self.send_collection_query(query);
        } else if self.collection_pending.get().is_none() {
            let query = checklist_query(slice.query.clone());
            if query != slice.query {
                self.send_collection_query(query);
            } else {
                *self.collection_query.borrow_mut() = query;
            }
        }
    }

    pub(super) fn refresh_collection(&self, ui: &MainWindow, slices: &Slices, ctx: &ViewContext) {
        // A presentation-only state for the verification phase; never publish it as runtime evidence.
        let display = (super::freshness::inventory_updating(slices)
            && slices.collection.inventory != runtime::collection::RefreshState::Running)
            .then(|| {
                let mut collection = (*slices.collection).clone();
                collection.inventory = runtime::collection::RefreshState::Running;
                collection
            });
        let collection = display.as_ref().unwrap_or(&slices.collection);
        let mut collection_view = self.collection.borrow_mut();
        crate::collection::update_progress(&mut collection_view, ui, collection, ctx.now);
        let mut crafting = self.crafting.borrow_mut();
        let foundry_query = self.foundry_query.borrow().clone();
        crafting.update_warm_art(collection, &foundry_query);
        let page = ui.get_page();
        if page == Page::Foundry.index() as i32 {
            let projected = crafting.projected(collection, &foundry_query);
            *self.foundry_query.borrow_mut() = projected.query.clone();
            if ui.get_collection_search_text().as_str() != projected.query.search {
                ui.set_collection_search_text(projected.query.search.clone().into());
            }
            let (width, height, offset) = self.collection_geometry.get();
            collection_view.geometry(width, height, offset);
            collection_view.update(ui, &projected, &projected.query, false, false, ctx.now);
            crafting.update(ui, &projected, false, ctx.now);
            crafting.tick_art(ui, &mut collection_view);
            let collection_entry = slices
                .collection
                .rows
                .iter()
                .take(12)
                .filter_map(|row| row.image_url())
                .collect::<Vec<_>>();
            collection_view.set_warm_urls(
                crafting
                    .warm_nearby()
                    .iter()
                    .take(4)
                    .cloned()
                    .chain(collection_entry.iter().take(4).cloned())
                    .chain(crafting.warm_nearby().iter().skip(4).cloned())
                    .chain(collection_entry.iter().skip(4).cloned())
                    .chain(crafting.warm_current().iter().cloned()),
            );
        } else {
            if ui.get_collection_search_text().as_str() != self.collection_query.borrow().search {
                ui.set_collection_search_text(self.collection_query.borrow().search.clone().into());
            }
            if page == Page::Collection.index() as i32 {
                let pending = self.collection_pending.get().is_some();
                let mut desired = self.collection_query.borrow().clone();
                desired.page = collection.query.page;
                if pending && desired != collection.query {
                    collection_view.set_warm_urls(Vec::new());
                }
                let (width, height, offset) = self.collection_geometry.get();
                collection_view.geometry(width, height, offset);
                collection_view.set_extra_art(Vec::new(), false);
                collection_view.set_extra_warm(Vec::new());
                collection_view.update(
                    ui,
                    collection,
                    &self.collection_query.borrow(),
                    pending,
                    ctx.epochs.get(SliceId::Collection) == 0,
                    ctx.now,
                );
                if collection.inventory == runtime::collection::RefreshState::Running
                    && !collection.ownership_verified
                    && collection.saved_mastery_helper_holdings.is_none()
                    && collection.rows.is_empty()
                {
                    ui.set_collection_page_label("Loading inventory…".into());
                }
                collection_view.tick(ui);
                if !pending {
                    collection_view.set_warm_urls(
                        slices
                            .collection
                            .nearby_art
                            .iter()
                            .take(4)
                            .cloned()
                            .chain(crafting.warm_current().iter().take(4).cloned())
                            .chain(collection.nearby_art.iter().skip(4).cloned())
                            .chain(crafting.warm_current().iter().skip(4).cloned()),
                    );
                }
            } else {
                if !crate::collection::checklist_available(collection) {
                    collection_view.withdraw_private(ui);
                }
                // Warm the first screen of both destinations while they are hidden.
                let collection_entry = slices
                    .collection
                    .rows
                    .iter()
                    .take(12)
                    .filter_map(|row| row.image_url())
                    .collect::<Vec<_>>();
                collection_view.set_warm_urls(
                    collection_entry
                        .iter()
                        .take(4)
                        .cloned()
                        .chain(crafting.warm_current().iter().take(4).cloned())
                        .chain(collection_entry.iter().skip(4).cloned())
                        .chain(crafting.warm_current().iter().skip(4).cloned())
                        .chain(collection.nearby_art.iter().cloned()),
                );
            }
            // Withdraw private holdings even while Foundry is not visible.
            crafting.update(ui, collection, true, ctx.now);
        }
        if page != Page::Relics.index() as i32 || ui.get_relic_view() != 0 {
            collection_view.tick_warm();
        }
        self.invalidate_artwork();
    }

    pub(super) fn send_collection_query(&self, query: CollectionQuery) {
        let query = checklist_query(query);
        *self.collection_query.borrow_mut() = query.clone();
        self.collection_pending.set(Some(
            self.runtime.dispatch(CollectionIntent::SetQuery(query)),
        ));
        if let Some(ui) = self.ui.upgrade() {
            self.refresh(&ui, &[]);
        }
    }

    fn edit_collection_query(&self, edit: impl FnOnce(&mut CollectionQuery)) {
        let foundry = self
            .ui
            .upgrade()
            .is_some_and(|ui| ui.get_page() == Page::Foundry.index() as i32);
        if foundry {
            edit(&mut self.foundry_query.borrow_mut());
            if let Some(ui) = self.ui.upgrade() {
                self.refresh(&ui, &[]);
            }
        } else {
            let mut query = self.collection_query.borrow().clone();
            edit(&mut query);
            self.send_collection_query(query);
        }
    }

    fn collection_page(&self, delta: isize) {
        self.edit_collection_query(|q| q.page = q.page.saturating_add_signed(delta).max(1));
    }
}

fn wire_foundry_status(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_foundry_status_filter(move |index| {
        if let Some(state) = weak.upgrade() {
            state.edit_collection_query(|q| {
                q.page = 1;
                q.ownership = if index == 1 || index == 3 {
                    Ownership::Owned
                } else {
                    Ownership::All
                };
                q.mastery = if index == 2 || index == 3 {
                    MasteryFilter::Mastered
                } else {
                    MasteryFilter::All
                };
            });
        }
    });
}

fn wire_filters(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_collection_search(move |text| {
        if let Some(state) = weak.upgrade() {
            state.edit_collection_query(|q| {
                q.search = text.to_string();
                q.page = 1;
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_clear_filters(move || {
        if let Some(state) = weak.upgrade() {
            state.edit_collection_query(|q| {
                q.category = None;
                q.checklist_group = None;
                q.ownership = Ownership::All;
                q.mastery = MasteryFilter::All;
                q.page = 1;
            });
        }
    });
    wire_foundry_status(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_collection_ownership(move |index| {
        if let Some(state) = weak.upgrade()
            && crate::collection::checklist_available(&state.slices.borrow().collection)
        {
            state.edit_collection_query(|q| {
                q.ownership = match index {
                    OwnershipFilter::Owned => Ownership::Owned,
                    OwnershipFilter::Missing => Ownership::Missing,
                    OwnershipFilter::All => Ownership::All,
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_mastery_filter(move |index| {
        if let Some(state) = weak.upgrade()
            && crate::collection::checklist_available(&state.slices.borrow().collection)
        {
            state.edit_collection_query(|q| {
                q.mastery = match index {
                    MasterySelection::Mastered => MasteryFilter::Mastered,
                    MasterySelection::Unmastered => MasteryFilter::Unmastered,
                    MasterySelection::All => MasteryFilter::All,
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_category(move |index| {
        if let Some(state) = weak.upgrade()
            && let Some((group, _)) = usize::try_from(index).ok().and_then(|i| CATEGORIES.get(i))
        {
            state.edit_collection_query(|q| {
                q.category = None;
                q.checklist_group = *group;
                q.page = 1;
            });
        }
    });
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_collection_progress_toggle(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            let opening = !ui.get_collection_progress_open();
            ui.set_collection_progress_open(opening);
            if opening {
                ui.set_mastery_helper_open(false);
            }
            state.refresh(&ui, &[]);
        }
    });
    wire_filters(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_collection_mastery_action_clicked(move |action| {
        if let Some(state) = weak.upgrade() {
            match action {
                MasteryAction::Setup | MasteryAction::Diagnostics => {
                    if let Some(ui) = state.ui.upgrade() {
                        let page = if action == MasteryAction::Setup {
                            Page::Setup
                        } else {
                            Page::Diagnostics
                        };
                        ui.set_page(page.index() as i32);
                        ui.invoke_page_changed(page.index() as i32);
                    }
                }
                MasteryAction::RefreshData => {
                    state.runtime.dispatch(CollectionIntent::RefreshItemData);
                }
                MasteryAction::Hidden => {}
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_previous(move || {
        if let Some(state) = weak.upgrade() {
            state.collection_page(-1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_next(move || {
        if let Some(state) = weak.upgrade() {
            state.collection_page(1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_refresh(move || {
        if let Some(state) = weak.upgrade() {
            let id = state.runtime.dispatch(CollectionIntent::RefreshInventory);
            state.intents.borrow_mut().insert(id, "REFRESH INVENTORY");
            *state.last_intent.borrow_mut() = Some("REFRESH INVENTORY: sent".into());
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_collection_geometry(move |width, height, offset| {
        if let Some(state) = weak.upgrade()
            && state.collection_geometry.replace((width, height, offset)) != (width, height, offset)
        {
            state.invalidate_artwork();
        }
    });
}

#[cfg(test)]
mod collection_query_tests {
    use super::*;

    #[test]
    fn legacy_mastered_is_normalized_for_the_checklist() {
        let query = checklist_query(CollectionQuery {
            ownership: Ownership::Mastered,
            ..Default::default()
        });
        assert!(query.catalogue);
        assert_eq!(query.ownership, Ownership::All);
        assert_eq!(query.mastery, MasteryFilter::Mastered);
    }
}
