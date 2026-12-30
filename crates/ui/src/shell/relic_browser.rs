use runtime::Slices;
use runtime::collection::{CollectionSlice, DatasetFreshness};
use runtime::relics;
use warframe_acquisition::CatalogLoadSource;

use std::rc::Rc;

use super::State;
use crate::MainWindow;
use crate::view::Page;

const PAGE_SIZE: usize = 24;

fn source(freshness: &DatasetFreshness, collection: &CollectionSlice) -> &'static str {
    if collection.relic_catalog.is_none()
        && collection
            .overlay_data
            .catalog
            .as_ref()
            .is_some_and(|catalog| catalog.has_relic_tables())
    {
        return if freshness.failed {
            "Item catalogue · relic refresh failed"
        } else {
            "Item catalogue · relic feed unavailable"
        };
    }
    if freshness.refreshing {
        "Refreshing catalogue"
    } else if freshness.failed && collection.relic_catalog.is_some() {
        "Refresh failed · using last validated catalogue"
    } else if freshness.failed {
        "Catalogue refresh failed"
    } else {
        match collection
            .relic_catalog
            .as_ref()
            .map(|catalog| catalog.source)
        {
            Some(CatalogLoadSource::Network) => "Public relic catalogue",
            Some(CatalogLoadSource::StaleCache) => "Cached public relic catalogue",
            None => "Catalogue unavailable",
        }
    }
}

impl State {
    pub(super) fn refresh_relic_browser(&self, ui: &MainWindow, slices: &Slices, now: u64) {
        let collection = &slices.collection;
        let holdings = super::relics::holdings(collection);
        let catalogue_available = collection.relic_catalog.is_some()
            || collection
                .overlay_data
                .catalog
                .as_ref()
                .is_some_and(|catalog| catalog.has_relic_tables());
        ui.set_relic_browse_catalogue_available(catalogue_available);
        ui.set_relic_browse_catalogue_loading(collection.relic_freshness.refreshing);
        let owned_only = holdings.is_some_and(|held| {
            self.relic_browser_owned_choice.get().unwrap_or_else(|| {
                held.absence_known || held.rows.iter().any(|row| row.quantity > 0)
            })
        });
        if ui.get_relic_browse_owned() != i32::from(owned_only) {
            self.relic_browser_page.set(0);
            ui.set_relic_browse_scroll_revision(
                ui.get_relic_browse_scroll_revision().wrapping_add(1),
            );
        }
        ui.set_relic_browse_owned(i32::from(owned_only));
        let search = self.relic_browser_search.borrow();
        let target = self.mastery_helper.relic_target.borrow().clone();
        let mut view = self.relic_browser.borrow_mut();
        let target_changed = view.target_changed(&target);
        let scroll_changed = view.set_scroll_revision(ui.get_relic_browse_scroll_revision());
        drop(view);
        if target.is_some() && (target_changed || scroll_changed) {
            ui.set_relic_browse_search_pending(false);
        }
        if !ui.get_relic_browse_search_pending()
            && ui.get_relic_browse_search_text().as_str() != search.as_str()
        {
            ui.set_relic_browse_search_text(search.clone().into());
        }
        let mut rows = relics::browse_with_catalog(
            collection
                .relic_catalog
                .as_ref()
                .map(|catalog| catalog.index.as_ref()),
            collection.overlay_data.catalog.as_deref(),
            holdings,
            &search,
        );
        if owned_only {
            rows.retain(|row| row.owned.is_some_and(|owned| owned.count > 0));
        }
        if let Some((path, _)) = &target
            && let Some(index) = rows
                .iter()
                .position(|row| row.refinement_paths.contains(path))
        {
            let selected = rows.remove(index);
            rows.insert(0, selected);
        }
        let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.relic_browser_page.get().min(pages - 1);
        self.relic_browser_page.set(page);
        let matched = if !catalogue_available {
            String::new()
        } else if rows.is_empty() {
            if owned_only && !search.trim().is_empty() {
                "No owned relics match".to_owned()
            } else if owned_only && holdings.is_some_and(|held| !held.absence_known) {
                "No owned relics in the available inventory".to_owned()
            } else if owned_only {
                "0 owned relics".to_owned()
            } else {
                "No relics match the search".to_owned()
            }
        } else {
            format!(
                "{} relic{}",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" }
            )
        };
        let ownership = super::relics::ownership_status(
            collection,
            now,
            slices.setup.mode == runtime::AccessMode::Full,
            super::freshness::inventory_updating(slices),
        );
        let catalogue = source(&collection.relic_freshness, collection);
        ui.set_relic_browse_status(
            [matched.as_str(), catalogue, ownership.as_str()]
                .into_iter()
                .filter(|status| !status.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
                .into(),
        );
        ui.set_relic_browse_page_label(
            crate::view::page_range(rows.len(), page, PAGE_SIZE, "relic", "relics").into(),
        );
        ui.set_relic_browse_can_previous(page > 0);
        ui.set_relic_browse_can_next(page + 1 < pages);
        let rows = rows
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .collect();
        let mut view = self.relic_browser.borrow_mut();
        view.set_target(target);
        view.set_search(&search);
        view.set_rows(rows);
        let visible = ui.get_page() == Page::Relics.index() as i32 && ui.get_relic_view() == 0;
        view.tick(ui, &mut self.collection.borrow_mut(), visible);
    }

    pub(super) fn relic_browser_page(&self, delta: isize) {
        self.relic_browser_page
            .set(self.relic_browser_page.get().saturating_add_signed(delta));
        if let Some(ui) = self.ui.upgrade() {
            ui.set_relic_browse_scroll_revision(
                ui.get_relic_browse_scroll_revision().wrapping_add(1),
            );
            self.refresh(&ui, &[]);
        }
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_browse_all_relics(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.relic_browser_owned_choice.set(Some(false));
            state.relic_browser_search.borrow_mut().clear();
            state.mastery_helper.relic_target.borrow_mut().take();
            state.relic_browser_page.set(0);
            ui.set_relic_browse_search_pending(false);
            ui.set_relic_browse_scroll_revision(
                ui.get_relic_browse_scroll_revision().wrapping_add(1),
            );
            ui.set_relic_view(0);
            ui.set_page(Page::Relics.index() as i32);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_browse_search(move |search| {
        if let Some(state) = weak.upgrade() {
            *state.relic_browser_search.borrow_mut() = search.to_string();
            state.mastery_helper.relic_target.borrow_mut().take();
            state.relic_browser_page.set(0);
            if let Some(ui) = state.ui.upgrade() {
                ui.set_relic_browse_scroll_revision(
                    ui.get_relic_browse_scroll_revision().wrapping_add(1),
                );
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_browse_set_owned(move |value| {
        if let Some(state) = weak.upgrade()
            && super::relics::holdings(&state.slices.borrow().collection).is_some()
        {
            let owned_only = Some(value == 1);
            if state.relic_browser_owned_choice.replace(owned_only) == owned_only {
                return;
            }
            state.mastery_helper.relic_target.borrow_mut().take();
            state.relic_browser_page.set(0);
            if let Some(ui) = state.ui.upgrade() {
                ui.set_relic_browse_scroll_revision(
                    ui.get_relic_browse_scroll_revision().wrapping_add(1),
                );
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_browse_previous(move || {
        if let Some(state) = weak.upgrade() {
            state.relic_browser_page(-1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_browse_next(move || {
        if let Some(state) = weak.upgrade() {
            state.relic_browser_page(1);
        }
    });
}
