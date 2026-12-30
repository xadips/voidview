use std::time::{Duration, Instant};

use runtime::SliceId;

use super::{Shell, State};
use crate::MainWindow;
use crate::collection::{CatalogueArt, StartupArtwork};

const CATALOGUE_WAIT: Duration = Duration::from_secs(8);

pub(super) struct Warmup {
    started: Instant,
    initial: Option<StartupArtwork>,
    finished: bool,
    catalogue_art: CatalogueArt,
}

impl Warmup {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            initial: None,
            finished: false,
            catalogue_art: CatalogueArt::default(),
        }
    }
}

impl Shell {
    /// Advance startup preparation on the UI thread and report completed work.
    pub fn startup_progress(&self) -> (usize, usize) {
        self.state.startup_progress(&self.ui)
    }
}

impl State {
    pub(super) fn startup_progress(&self, ui: &MainWindow) -> (usize, usize) {
        if self.startup.borrow().is_none() {
            *self.startup.borrow_mut() = Some(Warmup::new());
        }
        let started = self.startup.borrow().as_ref().unwrap().started;
        if self.startup.borrow().as_ref().unwrap().initial.is_none() {
            let collection = self.slices.borrow().collection.clone();
            let waiting = self.epochs.get().get(SliceId::Collection) == 0
                || (self.collection_pending.get().is_some() && collection.rows.is_empty())
                || (collection.item_catalog_loading && !collection.item_catalog_available);
            if waiting && started.elapsed() < CATALOGUE_WAIT {
                return (0, 1);
            }
            let slices = self.slices.borrow();
            let now = platform::unix_now().unwrap_or(0);
            self.refresh_relic_browser(ui, &slices, now);
            self.refresh_rivens(
                ui,
                &slices.rivens,
                super::freshness::inventory_display_state(&slices),
                now,
            );
            self.refresh_selling_page(ui, &slices, now);
            let mut urls: Vec<_> = collection
                .rows
                .iter()
                .filter_map(|row| row.image_url())
                .collect();
            urls.extend(self.crafting.borrow().warm_current().iter().cloned());
            urls.extend(
                self.relic_browser
                    .borrow()
                    .startup_artwork_urls(ui.get_density_preference() == 2),
            );
            self.startup.borrow_mut().as_mut().unwrap().initial = Some(StartupArtwork::new(urls));
        }

        let mut startup = self.startup.borrow_mut();
        let startup = startup.as_mut().unwrap();
        if !startup.finished {
            let initial = startup.initial.as_mut().unwrap();
            self.collection.borrow_mut().tick_startup_artwork(initial);
            startup.finished = true;
            // Let the catalogue archive begin once the first screens have their art.
            self.invalidate_artwork();
        }
        (1, 1)
    }

    /// Download the whole catalogue's artwork after the first screens are ready. Public data,
    /// so it follows the catalogue's own rule: every access mode, no first-run gate, and only
    /// when artwork is enabled at all. Returns true while the next step needs another poll.
    pub(super) fn tick_catalogue_art(&self) -> bool {
        let mut startup = self.startup.borrow_mut();
        let Some(startup) = startup.as_mut().filter(|startup| startup.finished) else {
            return false;
        };
        let art = &mut startup.catalogue_art;
        // The runtime's own index: no second parse, and it covers network-loaded catalogues.
        let (stamp, catalog) = {
            let slices = self.slices.borrow();
            (
                slices.collection.item_catalog_fetched_unix,
                slices.collection.overlay_data.catalog.clone(),
            )
        };
        let available = catalog.is_some();
        let mut collection = self.collection.borrow_mut();
        collection.initialize_loader();
        let loader = collection.shared_loader();
        art.tick(loader.as_ref(), stamp, catalog.as_ref())
            || (loader.is_none() && available && collection.artwork_enabled())
    }

    /// The Diagnostics value, or `None` when artwork downloads are disabled.
    pub(super) fn artwork_cache_text(&self) -> Option<String> {
        if !self.collection.try_borrow().ok()?.artwork_enabled() {
            return None;
        }
        let startup = self.startup.borrow();
        startup
            .as_ref()
            .map(|startup| startup.catalogue_art.summary())
    }

    pub(super) fn tick_startup_background(&self) -> bool {
        let waiting = self.tick_catalogue_art();
        let mut startup = self.startup.borrow_mut();
        let Some(startup) = startup.as_mut() else {
            return false;
        };
        if !startup.finished {
            return false;
        }
        if let Some(initial) = &mut startup.initial
            && initial.progress().0 < initial.progress().1
        {
            self.collection.borrow_mut().tick_startup_artwork(initial);
            return true;
        }
        waiting
    }
}
