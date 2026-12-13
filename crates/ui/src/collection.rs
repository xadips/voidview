//! Bounded card projection and off-thread artwork delivery for the Collection page.
mod cache;
mod catalogue_art;
mod presentation;
mod progress;
mod saved;
mod startup;
pub(crate) use catalogue_art::CatalogueArt;
use progress::progress_row;
use saved::source_qualifier;
pub(crate) use saved::{checklist_available, helper_holdings, saved_notice};
pub(crate) use startup::StartupArtwork;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hashlink::LinkedHashMap;
use runtime::collection::{
    ChecklistCounts, ChecklistGroup, ChecklistMastery, ChecklistOwnership, CollectionQuery,
    CollectionRow, CollectionSlice, MasteryFilter, Ownership, RefreshState,
};
use slint::{Image, Model, ModelRc, VecModel};
#[cfg(test)]
use slint::{Rgba8Pixel, SharedPixelBuffer};
use thumbnails::{Error, Loader, Ticket};

use crate::{CollectionCard, MainWindow, MasteryAction};

const CARD_WIDTH: f32 = 170.0;
const CARD_HEIGHT: f32 = 190.0;
const RECENT_ART_LIMIT: usize = 512;
const RECENT_ART_BYTES: usize = 48 * 1024 * 1024;
const WARM_ART_LIMIT: usize = 48;
const WARM_IN_FLIGHT: usize = 2;

pub(crate) trait ArtTicket {
    fn result(&self) -> Option<thumbnails::Outcome>;
}
impl ArtTicket for Ticket {
    fn result(&self) -> Option<thumbnails::Outcome> {
        self.try_result()
    }
}
pub(crate) trait ArtLoader {
    fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error>;
    fn prefetch(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
        self.request(url)
    }
    /// The shared loader, for background archiving through the same queue as visible work.
    fn shared(&self) -> Option<Loader> {
        None
    }
}
impl ArtLoader for Loader {
    fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
        Loader::request(self, url).map(|ticket| Box::new(ticket) as Box<dyn ArtTicket>)
    }
    fn prefetch(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
        Loader::prefetch(self, url).map(|ticket| Box::new(ticket) as Box<dyn ArtTicket>)
    }
    fn shared(&self) -> Option<Loader> {
        Some(self.clone())
    }
}

enum Art {
    Pending {
        ticket: Box<dyn ArtTicket>,
        foreground: bool,
    },
    Ready(Image),
    Retry(Instant),
    Busy(Instant),
}

pub(crate) struct CollectionView {
    loader: Option<Box<dyn ArtLoader>>,
    initializing: Option<std::sync::mpsc::Receiver<Result<Loader, Error>>>,
    art: HashMap<String, Art>,
    recent_art: LinkedHashMap<String, usize>,
    recent_art_bytes: usize,
    warm: Vec<String>,
    scroll_warm: Vec<String>,
    extra_warm: Vec<String>,
    warm_pending: HashSet<String>,
    warm_retry: Option<Instant>,
    relic_wanted: HashSet<String>,
    startup_pending: HashMap<String, bool>,
    extra_art: Vec<String>,
    extra_art_only: bool,
    rows: Vec<CollectionRow>,
    width: f32,
    height: f32,
    offset: f32,
    scroll_forward: bool,
    verified: bool,
    mastered_art: Option<Image>,
    shown: Option<CollectionQuery>,
    shown_page: Option<i32>,
    shown_counts: (usize, usize, usize, usize),
    shown_category_count: usize,
    wanted: HashSet<String>,
    dirty: bool,
    rows_dirty: bool,
    revision: i32,
    progress: Option<Arc<BTreeMap<ChecklistGroup, ChecklistCounts>>>,
}

/// Whether a layout reported a finite, positive size and a finite scroll offset.
fn has_geometry(width: f32, height: f32, offset: f32) -> bool {
    width.is_finite() && height.is_finite() && offset.is_finite() && width > 0.0 && height > 0.0
}

/// Geometry agrees with collection.slint. One row before and after is prefetched.
fn visible(count: usize, width: f32, height: f32, offset: f32) -> std::ops::Range<usize> {
    if !has_geometry(width, height, offset) {
        return 0..0;
    }
    let columns = (width / CARD_WIDTH).floor().max(1.0) as usize;
    let first = ((offset.max(0.0) / CARD_HEIGHT).floor() as usize).saturating_sub(1);
    let last = (((offset.max(0.0) + height) / CARD_HEIGHT).ceil() as usize).saturating_add(1);
    first.saturating_mul(columns).min(count)..last.saturating_mul(columns).min(count)
}

fn mastered_art() -> Option<Image> {
    Image::load_from_data(include_bytes!("../assets/mastered.png"), Some("png")).ok()
}

fn source_ages(collection: &CollectionSlice, now: u64) -> (String, String) {
    let catalogue = collection.item_catalog_fetched_unix.map_or_else(
        || "Catalogue: age unknown".to_owned(),
        |stamp| format!("Catalogue: {} ago", crate::view::age(now, stamp)),
    );
    let inventory = collection.snapshot.as_ref().map_or_else(
        || "Inventory: no observation".to_owned(),
        |snapshot| {
            let source = if collection.snapshot_live {
                "live"
            } else {
                "saved"
            };
            match u64::try_from(snapshot.observed_at().unix_seconds()) {
                Ok(stamp) => format!("Inventory ({source}): {} ago", crate::view::age(now, stamp)),
                Err(_) => format!("Inventory ({source}): age unknown"),
            }
        },
    );
    (catalogue, inventory)
}

pub(crate) const CATEGORIES: [(Option<ChecklistGroup>, &str); 15] = [
    (None, "All"),
    (Some(ChecklistGroup::Warframes), "Warframes"),
    (Some(ChecklistGroup::Primary), "Primary"),
    (Some(ChecklistGroup::Secondary), "Secondary"),
    (Some(ChecklistGroup::Melee), "Melee"),
    (Some(ChecklistGroup::Archwing), "Archwings"),
    (Some(ChecklistGroup::OtherWeapons), "Other weapons"),
    (Some(ChecklistGroup::Companions), "Companions"),
    (Some(ChecklistGroup::PrimeParts), "Prime parts"),
    (Some(ChecklistGroup::Relics), "Relics"),
    (Some(ChecklistGroup::Resources), "Resources"),
    (Some(ChecklistGroup::Blueprints), "Blueprints"),
    (Some(ChecklistGroup::Vehicles), "Vehicles"),
    (Some(ChecklistGroup::Mods), "Mods"),
    (Some(ChecklistGroup::Arcanes), "Arcanes"),
];

pub(crate) fn update_progress(
    view: &mut CollectionView,
    ui: &MainWindow,
    collection: &CollectionSlice,
    now: u64,
) {
    if !view
        .progress
        .as_ref()
        .is_some_and(|progress| Arc::ptr_eq(progress, &collection.checklist_group_progress))
    {
        // List named categories first, then the unclassified group.
        let rows = CATEGORIES
            .iter()
            .skip(1)
            .chain(CATEGORIES.iter().take(1))
            .filter_map(|(group, label)| {
                let group = group.unwrap_or(ChecklistGroup::Unclassified);
                collection
                    .checklist_group_progress
                    .get(&group)
                    .map(|counts| {
                        progress_row(
                            if group == ChecklistGroup::Unclassified {
                                "Unclassified"
                            } else {
                                label
                            },
                            counts,
                        )
                    })
            })
            .collect::<Vec<_>>();
        ui.set_collection_progress_rows(ModelRc::from(std::rc::Rc::new(VecModel::from(rows))));
        view.progress = Some(Arc::clone(&collection.checklist_group_progress));
    }
    let saved_evidence = collection.saved_mastery_helper_holdings.is_some();
    let evidence = if saved_evidence {
        saved_notice(collection, now)
    } else if collection.live_read && collection.checklist_verified {
        inventory_copy(
            collection.inventory,
            [
                "Last inventory refresh failed; showing retained live evidence",
                "Refreshing inventory; showing the last live evidence",
                "Live inventory and Mastery evidence",
            ],
        )
        .to_owned()
    } else if collection.live_read {
        inventory_copy(
            collection.inventory,
            [
                "Last inventory refresh failed; live checklist evidence unavailable",
                "Refreshing inventory; live checklist evidence unavailable",
                "Live inventory read; checklist evidence unavailable",
            ],
        )
        .to_owned()
    } else if collection.snapshot.is_some() {
        inventory_copy(
            collection.inventory,
            [
                "Inventory refresh failed; saved snapshot, ownership data and Mastery unavailable",
                "Refreshing inventory; saved snapshot, ownership data and Mastery unavailable",
                "Saved inventory snapshot; checklist ownership data and Mastery are unavailable",
            ],
        )
        .to_owned()
    } else {
        inventory_copy(
            collection.inventory,
            [
                "Inventory refresh failed; no live inventory or Mastery evidence",
                "Refreshing inventory; no live inventory or Mastery evidence",
                "No live inventory or Mastery evidence",
            ],
        )
        .to_owned()
    };
    let catalogue = if collection.item_catalog_available {
        ""
    } else {
        " Item catalogue unavailable."
    };
    ui.set_collection_progress_status(format!("{evidence}.{catalogue} Mastery totals include eligible entries and entries with unknown eligibility. Unknown includes partial coverage.").into());
}

/// Picks the progress sentence for the inventory refresh state: failed, running, idle.
fn inventory_copy(state: RefreshState, [failed, running, idle]: [&'static str; 3]) -> &'static str {
    match state {
        RefreshState::Failed => failed,
        RefreshState::Running => running,
        RefreshState::Idle => idle,
    }
}

/// The position of a checklist group in `CATEGORIES`, for the Slint category indices.
fn category_index(group: Option<ChecklistGroup>) -> i32 {
    CATEGORIES
        .iter()
        .position(|(candidate, _)| *candidate == group)
        .unwrap_or(0) as i32
}

impl CollectionView {
    pub(crate) fn withdraw_private(&mut self, ui: &MainWindow) {
        if !self.verified {
            return;
        }
        self.rows.clear();
        self.verified = false;
        self.shown = None;
        self.shown_counts = (0, 0, 0, 1);
        self.shown_category_count = 0;
        self.dirty = true;
        self.rows_dirty = true;
        ui.set_collection_cards(ModelRc::default());
        ui.set_collection_verified(false);
        ui.set_collection_summary("No ownership data · Mastered unknown".into());
    }

    #[cfg(test)]
    pub fn new(directory: Option<std::path::PathBuf>) -> Self {
        Self::start(directory, None)
    }

    pub(crate) fn with_artwork_wake(
        directory: Option<std::path::PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self::start(directory, Some(wake))
    }

    fn start(
        directory: Option<std::path::PathBuf>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let initializing = directory.and_then(|directory| {
            let (send, receive) = std::sync::mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("thumbnail-init".into())
                .spawn(move || {
                    let result = match &wake {
                        Some(wake) => Loader::new_with_wake(directory, Arc::clone(wake)),
                        None => Loader::new(directory),
                    };
                    let _ = send.send(result);
                    if let Some(wake) = wake {
                        wake();
                    }
                })
                .ok()
                .map(|_| receive)
        });
        Self {
            loader: None,
            initializing,
            art: HashMap::new(),
            recent_art: LinkedHashMap::new(),
            recent_art_bytes: 0,
            warm: Vec::new(),
            scroll_warm: Vec::new(),
            extra_warm: Vec::new(),
            warm_pending: HashSet::new(),
            warm_retry: None,
            relic_wanted: HashSet::new(),
            startup_pending: HashMap::new(),
            extra_art: Vec::new(),
            extra_art_only: false,
            rows: Vec::new(),
            width: 0.0,
            height: 0.0,
            offset: 0.0,
            scroll_forward: true,
            verified: false,
            mastered_art: mastered_art(),
            shown: None,
            shown_page: None,
            shown_counts: (0, 0, 0, 1),
            shown_category_count: 0,
            wanted: HashSet::new(),
            dirty: true,
            rows_dirty: true,
            revision: 0,
            progress: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_loader(&mut self, loader: Box<dyn ArtLoader>) {
        self.initializing = None;
        self.loader = Some(loader);
        self.art.clear();
        self.recent_art.clear();
        self.recent_art_bytes = 0;
        self.warm_pending.clear();
        self.relic_wanted.clear();
        self.startup_pending.clear();
        self.clear();
    }

    pub fn geometry(&mut self, width: f32, height: f32, offset: f32) {
        if offset.is_finite() && self.offset.is_finite() && offset != self.offset {
            self.scroll_forward = offset > self.offset;
        }
        self.width = width;
        self.height = height;
        self.offset = offset;
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.shown = None;
        self.shown_page = None;
        self.wanted.clear();
        self.prune_art();
        self.extra_art.clear();
        self.extra_warm.clear();
        self.scroll_warm.clear();
        self.extra_art_only = false;
        self.dirty = true;
        self.rows_dirty = true;
    }

    pub fn update(
        &mut self,
        ui: &MainWindow,
        collection: &CollectionSlice,
        query: &CollectionQuery,
        pending: bool,
        loading: bool,
        now: u64,
    ) {
        self.update_page(ui, collection, query, pending);
        ui.set_collection_mastered_art_available(self.mastered_art.is_some());
        ui.set_collection_mastered_art(self.mastered_art.clone().unwrap_or_default());
        if ui.get_collection_category_labels().row_count() != CATEGORIES.len() {
            let labels = CATEGORIES
                .iter()
                .map(|(_, label)| (*label).into())
                .collect::<Vec<_>>();
            ui.set_collection_category_labels(ModelRc::new(VecModel::from(labels)));
        }
        ui.set_collection_category_index(category_index(query.checklist_group));
        ui.set_collection_ownership_index(match query.ownership {
            Ownership::All => 0,
            Ownership::Owned => 1,
            Ownership::Missing => 2,
            Ownership::Mastered => 0,
            Ownership::Tradeable => 0,
        });
        ui.set_collection_mastery_filter_index(if query.ownership == Ownership::Mastered {
            1
        } else {
            match query.mastery {
                MasteryFilter::All => 0,
                MasteryFilter::Mastered => 1,
                MasteryFilter::Unmastered => 2,
            }
        });
        ui.set_collection_verified(checklist_available(collection));
        let summary = if checklist_available(collection) {
            let counts = collection.checklist_counts;
            let mastery = if counts.mastery_unknown > 0 && counts.mastery_known == 0 {
                "Mastered: unknown".to_owned()
            } else if counts.mastery_unknown > 0 {
                format!(
                    "Mastered: {} known · Mastery unknown: {}",
                    counts.mastered, counts.mastery_unknown
                )
            } else {
                format!("Mastered: {}", counts.mastered)
            };
            let unavailable = if counts.unknown > 0 {
                format!(" · No ownership data: {}", counts.unknown)
            } else {
                String::new()
            };
            format!(
                "All Items: {} · Owned: {} · Unowned: {}{} · {}",
                collection.total_entries, counts.owned, counts.unowned, unavailable, mastery
            )
        } else {
            format!(
                "All Items: {} · No ownership data · Mastered unknown",
                collection.total_entries
            )
        };
        ui.set_collection_summary(summary.into());
        let category_count = self.shown_category_count;
        let (catalogue_age, inventory_age) = source_ages(collection, now);
        ui.set_collection_catalogue_age(catalogue_age.into());
        ui.set_collection_inventory_age(inventory_age.into());
        let (first, last, matching, page_count) = self.shown_counts;
        let shown_query = self.shown.as_ref().unwrap_or(&collection.query);
        let category_total = if ui.get_page() == crate::view::Page::Collection.index() as i32
            && category_count > matching
        {
            format!(
                " · {category_count} in {}",
                if shown_query.checklist_group.is_some() {
                    "category"
                } else {
                    "collection"
                }
            )
        } else {
            String::new()
        };
        let noun = if matching == 1 { "match" } else { "matches" };
        let page_range = if page_count > 1 {
            format!(
                "{first}–{last} of {matching} {noun}{category_total} · Page {} of {page_count}",
                shown_query.page
            )
        } else {
            format!("{matching} {noun}{category_total}")
        };
        ui.set_collection_page_label(
            format!("{}{page_range}", if pending { "Updating… · " } else { "" }).into(),
        );
        let mut requested_filters = query.clone();
        requested_filters.page = shown_query.page;
        let can_navigate = !pending || requested_filters == *shown_query;
        let requested_page = if pending {
            query.page
        } else {
            shown_query.page
        };
        ui.set_collection_can_previous(can_navigate && requested_page > 1);
        ui.set_collection_can_next(can_navigate && requested_page < page_count);
        let (qualifier, warning) = source_qualifier(collection, loading);
        ui.set_collection_source_qualifier(qualifier.into());
        ui.set_collection_source_warning(warning);
        let (action, status) = collection_status(collection, pending, loading, now);
        ui.set_collection_mastery_action(action);
        ui.set_collection_status(status.into());
    }

    pub(crate) fn shared_loader(&self) -> Option<Loader> {
        self.loader.as_ref().and_then(|loader| loader.shared())
    }

    /// Whether this view has, or is still creating, a disk-backed loader.
    pub(crate) fn artwork_enabled(&self) -> bool {
        self.loader.is_some() || self.initializing.is_some()
    }

    pub(crate) fn initialize_loader(&mut self) {
        if let Some(receiver) = &self.initializing {
            match receiver.try_recv() {
                Ok(Ok(loader)) => {
                    self.loader = Some(Box::new(loader));
                    self.initializing = None;
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.initializing = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    /// Keep speculation bounded and share the same cache with visible work.
    pub(crate) fn set_warm_urls(&mut self, urls: impl IntoIterator<Item = String>) {
        let mut seen = HashSet::new();
        let warm = urls
            .into_iter()
            .filter(|url| seen.insert(url.clone()))
            .take(WARM_ART_LIMIT)
            .collect::<Vec<_>>();
        if self.warm != warm {
            self.warm = warm;
            for url in self.warm_pending.clone() {
                if !self.warm.contains(&url)
                    && !self.scroll_warm.contains(&url)
                    && !self.extra_warm.contains(&url)
                    && !self.wanted.contains(&url)
                {
                    self.warm_pending.remove(&url);
                }
            }
            self.prune_art();
        }
    }

    #[cfg(test)]
    fn set_warm_rows(&mut self, rows: &[CollectionRow]) {
        self.set_warm_urls(rows.iter().filter_map(CollectionRow::image_url));
    }

    /// Market prefetch: warm only these URLs (nearest first, bounded by `WARM_ART_LIMIT`) at the
    /// loader's background priority, dropping Collection's speculative sets and stale visible set.
    pub(crate) fn warm_only(&mut self, urls: Vec<String>) {
        if !self.wanted.is_empty() {
            self.wanted.clear();
            self.dirty = true;
        }
        self.scroll_warm.clear();
        self.extra_warm.clear();
        self.set_warm_urls(urls);
        self.prune_art();
        self.tick_warm();
    }

    pub(crate) fn pause_warm(&mut self) {
        self.cancel_warm();
    }

    fn cancel_warm(&mut self) {
        if !self.warm_pending.is_empty() {
            self.warm_pending.clear();
            self.prune_art();
        }
    }

    /// Whether the first layout has reported a usable width, height and scroll offset.
    fn has_geometry(&self) -> bool {
        has_geometry(self.width, self.height, self.offset)
    }

    pub(crate) fn visible_range(&self, count: usize) -> std::ops::Range<usize> {
        if !self.has_geometry() {
            // Geometry arrives after the first layout; hydrate the initial Foundry screen now.
            return 0..count.min(6);
        }
        visible(count, self.width, self.height, self.offset)
    }

    pub(crate) fn lookahead_range(&self, count: usize) -> std::ops::Range<usize> {
        if !self.has_geometry() {
            return 0..0;
        }
        let visible = self.visible_range(count);
        let columns = (self.width / CARD_WIDTH).floor().max(1.0) as usize;
        let ahead = columns.saturating_mul(2);
        if self.scroll_forward {
            visible.end..visible.end.saturating_add(ahead).min(count)
        } else {
            visible.start.saturating_sub(ahead)..visible.start
        }
    }

    pub(crate) fn set_extra_warm(&mut self, urls: Vec<String>) {
        self.extra_warm = urls;
    }

    pub(crate) fn first_projection_pending(&self) -> bool {
        self.rows_dirty
    }

    pub(crate) fn set_extra_art(&mut self, urls: Vec<String>, exclusive: bool) {
        self.extra_art = urls;
        self.extra_art_only = exclusive;
    }

    pub(crate) fn cached_art(&self, url: &str) -> Option<Image> {
        match self.art.get(url) {
            Some(Art::Ready(image)) => Some(image.clone()),
            _ => None,
        }
    }

    /// Process visible requests first; background work is canceled as the visible set changes.
    fn tick_art(&mut self) {
        self.initialize_loader();
        let range = self.visible_range(self.rows.len());
        let ahead = self.lookahead_range(self.rows.len());
        self.scroll_warm = if self.extra_art_only {
            Vec::new()
        } else {
            self.rows[ahead]
                .iter()
                .filter_map(CollectionRow::image_url)
                .collect()
        };
        let mut visible_urls: Vec<String> = if self.extra_art_only {
            Vec::new()
        } else {
            self.rows[range]
                .iter()
                .filter_map(CollectionRow::image_url)
                .collect()
        };
        visible_urls.extend(self.extra_art.iter().cloned());
        let wanted: HashSet<String> = visible_urls.iter().cloned().collect();
        let wanted_changed = wanted != self.wanted;
        if wanted_changed {
            self.wanted = wanted;
            self.prune_art();
            self.dirty = true;
        }
        let now = Instant::now();
        for url in visible_urls {
            self.poll_art(&url);
            if wanted_changed && matches!(self.art.get(&url), Some(Art::Ready(_))) {
                self.touch(&url);
            }
            self.request_visible(&url, now);
            if matches!(
                self.art.get(&url),
                Some(Art::Pending {
                    foreground: true,
                    ..
                })
            ) {
                // A visible Collection or Foundry subscription replaces its speculative one.
                self.warm_pending.remove(&url);
            }
        }
    }

    /// Warm a bounded subset after visible images, using the same loader and validated disk cache.
    pub(crate) fn tick_warm(&mut self) {
        self.warm_retry = None;
        self.initialize_loader();
        let mut canceled = false;
        for url in self.warm_pending.clone() {
            if !self.wanted.contains(&url)
                && !self.scroll_warm.contains(&url)
                && !self.extra_warm.contains(&url)
                && !self.warm.contains(&url)
            {
                self.warm_pending.remove(&url);
                canceled = true;
            } else {
                self.poll_art(&url);
            }
        }
        if canceled {
            self.prune_art();
        }
        let now = Instant::now();
        // Foreground requests have already been queued before this pass.  A slow
        // visible image does not prevent low-priority cache lookups for upcoming cards.
        if self
            .wanted
            .iter()
            .any(|url| matches!(self.art.get(url), None | Some(Art::Busy(_))))
        {
            return;
        }
        let mut seen = HashSet::new();
        let candidates = self
            .scroll_warm
            .iter()
            .chain(&self.extra_warm)
            .chain(&self.warm)
            .filter(|&url| seen.insert(url.clone()))
            .take(WARM_ART_LIMIT)
            .cloned()
            .collect::<Vec<_>>();
        for url in candidates {
            if self.warm_pending.len() >= WARM_IN_FLIGHT {
                break;
            }
            if !self.wanted.contains(&url) && self.startup_pending.contains_key(&url) {
                self.warm_pending.insert(url.clone());
                self.poll_art(&url);
                continue;
            }
            let request = match self.art.get(&url) {
                None => true,
                Some(Art::Retry(at)) if *at <= now => true,
                Some(Art::Retry(at)) => {
                    self.note_warm_retry(*at);
                    false
                }
                _ => false,
            };
            if request && let Some(loader) = &self.loader {
                match loader.prefetch(&url) {
                    Ok(ticket) => {
                        self.art.insert(
                            url.clone(),
                            Art::Pending {
                                ticket,
                                foreground: false,
                            },
                        );
                        self.warm_pending.insert(url);
                    }
                    Err(Error::Busy) => {
                        self.note_warm_retry(now);
                        break;
                    }
                    Err(_) => {
                        let retry = now + Duration::from_secs(30);
                        self.art.insert(url, Art::Retry(retry));
                        self.note_warm_retry(retry);
                    }
                }
            }
        }
    }

    fn note_warm_retry(&mut self, at: Instant) {
        self.warm_retry = Some(self.warm_retry.map_or(at, |prior| prior.min(at)));
    }

    pub fn tick(&mut self, ui: &MainWindow) {
        self.tick_art();
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if !self.rows_dirty {
            let cards = ui.get_collection_cards();
            for (index, row) in self.rows.iter().enumerate() {
                let Some(mut card) = cards.row_data(index) else {
                    continue;
                };
                if !card.has_image
                    && let Some(image) = row.image_url().and_then(|url| self.cached_art(&url))
                {
                    card.image = image;
                    card.has_image = true;
                    cards.set_row_data(index, card);
                }
            }
            return;
        }
        self.rows_dirty = false;
        let cards: Vec<_> = self
            .rows
            .iter()
            .map(|row| {
                let image = row
                    .image_url()
                    .and_then(|url| self.art.get(&url))
                    .and_then(|art| match art {
                        Art::Ready(image) => Some(image.clone()),
                        _ => None,
                    });
                let (detail, equipped, accessible) = presentation::card_details(row, self.verified);
                let mastered = self.verified && row.checklist_mastery == ChecklistMastery::Mastered;
                CollectionCard {
                    name: row.name.clone().into(),
                    category: category_index(Some(row.checklist_group)),
                    detail: detail.into(),
                    equipped: equipped.into(),
                    accessible_detail: accessible.into(),
                    unowned: self.verified
                        && row.checklist_ownership == ChecklistOwnership::Unowned,
                    mastered,
                    has_image: image.is_some(),
                    image: image.unwrap_or_default(),
                }
            })
            .collect();
        ui.set_collection_cards(ModelRc::new(VecModel::from(cards)));
    }
}

fn collection_status(
    collection: &CollectionSlice,
    pending: bool,
    loading: bool,
    now: u64,
) -> (MasteryAction, String) {
    if loading {
        (MasteryAction::Hidden, "Loading collection…".to_owned())
    } else if collection.saved_mastery_helper_holdings.is_some()
        && collection.item_catalog_available
    {
        (
            MasteryAction::Hidden,
            format!("{}.", saved_notice(collection, now)),
        )
    } else if collection.inventory == RefreshState::Running {
        (MasteryAction::Hidden, "Reading inventory…".to_owned())
    } else if collection.ownership_verified
        && !collection.live_read
        && collection.inventory == RefreshState::Failed
    {
        (
            if !collection.item_catalog_available && !collection.item_catalog_loading {
                MasteryAction::RefreshData
            } else {
                MasteryAction::Diagnostics
            },
            "Inventory read failed. Retry Refresh inventory in Data freshness, check item data or open Diagnostics."
                .to_owned(),
        )
    } else if !collection.item_catalog_available && collection.item_catalog_loading {
        if !collection.ownership_verified {
            (MasteryAction::Setup, "Loading item data for the collection… Confirm Full access in Settings to verify ownership and mastery.".to_owned())
        } else if !collection.live_read {
            (MasteryAction::Hidden, "Loading item data for the collection… Use Data freshness → Refresh inventory while Warframe is running to verify ownership and mastery.".to_owned())
        } else {
            (
                MasteryAction::Hidden,
                "Loading item data for the collection…".to_owned(),
            )
        }
    } else if !collection.item_catalog_available {
        if !collection.ownership_verified {
            (MasteryAction::RefreshData, "Item data is unavailable. Use Data freshness → Refresh item data. Confirm Full access in Settings to verify ownership and mastery.".to_owned())
        } else {
            (MasteryAction::RefreshData, "Item data is unavailable. Use Data freshness → Refresh item data, then Refresh inventory while Warframe is running to verify ownership and mastery.".to_owned())
        }
    } else if !collection.ownership_verified {
        (
            MasteryAction::Setup,
            "Confirm Full access in Settings to verify ownership and mastery.".to_owned(),
        )
    } else if !collection.live_read {
        (MasteryAction::Hidden, "Use Data freshness → Refresh inventory while Warframe is running to verify ownership and mastery this session.".to_owned())
    } else if collection.inventory == RefreshState::Failed {
        (
            MasteryAction::Diagnostics,
            "Inventory refresh failed; showing the previous read. Retry or open Diagnostics."
                .to_owned(),
        )
    } else if pending {
        (MasteryAction::Hidden, String::new())
    } else if collection.matching == 0 {
        (
            MasteryAction::Hidden,
            "No matches for these filters.".to_owned(),
        )
    } else {
        (MasteryAction::Hidden, String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_and_inventory_ages_use_their_own_observations() {
        let mut slice = CollectionSlice::default();
        assert_eq!(
            source_ages(&slice, 100),
            (
                "Catalogue: age unknown".into(),
                "Inventory: no observation".into()
            )
        );
        let snapshot = runtime::collection::fake_session::inventory().meta.unwrap();
        let observed = u64::try_from(snapshot.observed_at().unix_seconds()).unwrap();
        slice.snapshot = Some(snapshot);
        slice.item_catalog_fetched_unix = Some(observed + 60);
        assert_eq!(
            source_ages(&slice, observed + 120),
            (
                "Catalogue: 1m 00s ago".into(),
                "Inventory (saved): 2m 00s ago".into()
            )
        );
        slice.snapshot_live = true;
        assert_eq!(
            source_ages(&slice, observed + 120).1,
            "Inventory (live): 2m 00s ago"
        );
    }

    #[test]
    fn lookahead_tracks_scroll_direction_and_falls_back_before_layout() {
        let mut view = CollectionView::new(None);
        assert_eq!(view.visible_range(48), 0..6);
        assert_eq!(view.lookahead_range(48), 0..0);
        view.geometry(680.0, 380.0, 0.0);
        assert_eq!(view.visible_range(48), 0..12);
        assert_eq!(view.lookahead_range(48), 12..20);
        view.geometry(680.0, 380.0, 570.0);
        assert_eq!(view.visible_range(48), 8..24);
        assert_eq!(view.lookahead_range(48), 24..32);
        view.geometry(680.0, 380.0, 380.0);
        assert_eq!(view.visible_range(48), 4..20);
        assert_eq!(view.lookahead_range(48), 0..4);
    }

    #[test]
    fn geometry_is_bounded_and_overscanned() {
        assert_eq!(visible(48, 680.0, 380.0, 0.0), 0..12);
        assert_eq!(visible(48, 680.0, 380.0, 570.0), 8..24);
        assert_eq!(visible(48, 340.0, 190.0, 99999.0), 48..48);
        assert_eq!(visible(48, f32::NAN, 1.0, 0.0), 0..0);
    }
}

#[cfg(test)]
mod route_tests;
