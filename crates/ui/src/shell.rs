//! Slint owns the UI thread; the runtime publishes slices on its own thread. Subscription wakes
//! post a `Weak` callback to the event loop, which reads accumulated changes once and rebuilds
//! affected pages. Intents return immediately and their outcomes arrive through the same update.

mod arbitrations;
mod autocomplete;
mod collection;
pub(crate) mod column_preferences;
mod crafting;
mod data;
mod diagnostics;
mod freshness;
#[cfg(feature = "live-checks")]
mod live;
mod market;
mod market_listings;
mod mastery_helper;
mod relic_browser;
mod relics;
mod reminders;
mod rivens;
mod selling;
mod setup;
mod startup;
mod timers;
mod turnover;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
#[cfg(feature = "live-checks")]
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use platform::paths::Paths;
use runtime::access::{AccessIntent, AccessMode};
use runtime::collection::CollectionQuery;
use runtime::selling::SellingQuery;
use runtime::{IntentId, Outcome, Runtime, SliceId, Slices, Subscription};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

#[cfg(feature = "live-checks")]
pub use self::live::LiveCheckOptions;
#[cfg(feature = "live-checks")]
use self::live::LiveState;
use self::market::{MarketUiState, clear_market_credentials};
use crate::collection::CollectionView;
#[cfg(feature = "live-checks")]
use crate::livecheck::{LiveResult, NotifierState};
use crate::renderer::Selection;
use crate::view::{self, About, Epochs, ModelCheck, Page, ViewContext};
use crate::{MainWindow, PageData};

#[derive(Clone, Debug)]
pub struct ShellOptions {
    pub page: Page,
    /// Open My orders when the starting page is Market.
    pub market_orders: bool,
    pub about: About,
    pub selection: Option<Selection>,
    #[cfg(feature = "live-checks")]
    pub live_check: Option<LiveCheckOptions>,
    pub paths: Option<Paths>,
    pub artwork: bool,
    pub allow_storage_clear: bool,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            page: Page::Collection,
            market_orders: false,
            about: About::default(),
            selection: None,
            #[cfg(feature = "live-checks")]
            live_check: None,
            paths: None,
            artwork: false,
            allow_storage_clear: false,
        }
    }
}

struct State {
    ui: slint::Weak<MainWindow>,
    autocomplete: RefCell<autocomplete::Autocomplete>,
    runtime: Runtime,
    subscription: Subscription,
    slices: RefCell<Slices>,
    delivered: Cell<[u64; SliceId::ALL.len()]>,
    last_whisper: Cell<u64>,
    /// Epochs from the same subscription read as `slices`.
    epochs: Cell<Epochs>,
    wakeups: Cell<u64>,
    pages: Rc<VecModel<PageData>>,
    freshness_statuses: RefCell<Option<freshness::HeaderModel>>,
    intents: RefCell<HashMap<IntentId, &'static str>>,
    last_intent: RefCell<Option<String>>,
    setup_selected: Cell<Option<AccessMode>>,
    setup_pending: Cell<Option<IntentId>>,
    setup_result: RefCell<String>,
    setup_result_target: Cell<setup::ResultTarget>,
    clear_storage: Cell<Option<crate::storage::ClearStorage>>,
    allow_storage_clear: bool,
    paths: Option<Paths>,
    models: RefCell<ModelCheck>,
    report_busy: Cell<bool>,
    report_result: RefCell<String>,
    about: About,
    selection: Option<Selection>,
    scale: Cell<f32>,
    graphics_api: Rc<RefCell<Option<String>>>,
    graphics_api_shown: RefCell<Option<String>>,
    #[cfg(feature = "live-checks")]
    notifier: Cell<NotifierState>,
    #[cfg(feature = "live-checks")]
    live: Option<LiveState>,
    reminders: RefCell<reminders::Reminders>,
    circuit_artwork: RefCell<timers::CircuitArtwork>,
    arbitrations: RefCell<arbitrations::ArbitrationView>,
    arbitrations_timer: slint::Timer,
    collection: RefCell<CollectionView>,
    data_art: RefCell<data::art::Artwork>,
    crafting: RefCell<crafting::CraftView>,
    collection_geometry: Cell<(f32, f32, f32)>,
    artwork_timer: slint::Timer,
    startup: RefCell<Option<startup::Warmup>>,
    collection_query: RefCell<CollectionQuery>,
    collection_pending: Cell<Option<IntentId>>,
    foundry_query: RefCell<CollectionQuery>,
    mastery_helper: mastery_helper::HelperState,
    selling_query: RefCell<SellingQuery>,
    selling_page: Cell<usize>,
    inventory: RefCell<selling::InventoryState>,
    market: RefCell<MarketUiState>,
    public_listings: RefCell<Option<market_listings::Inspection>>,
    composer: RefCell<market_listings::Composer>,
    buy: RefCell<market_listings::Browse>,
    market_visible_books: RefCell<Vec<runtime::mastery_prices::BookKey>>,
    market_book_requests: RefCell<Vec<runtime::mastery_prices::BookKey>>,
    relic_browser: RefCell<crate::relic_browser::RelicBrowserView>,
    relic_browser_search: RefCell<String>,
    relic_browser_page: Cell<usize>,
    relic_browser_owned_choice: Cell<Option<bool>>,
    relic_query: RefCell<runtime::relics::Query>,
    relic_page: Cell<usize>,
    relic_had_holdings: Cell<bool>,
    riven_query: RefCell<runtime::rivens::RivensQuery>,
    riven_page: Cell<usize>,
}

/// Interval for refreshing displayed ages while runtime slices are unchanged.
const AGE_REFRESH: Duration = Duration::from_secs(30);

pub struct Shell {
    ui: MainWindow,
    state: Rc<State>,
    _ages: slint::Timer,
    _timer_overview: slint::Timer,
}

#[cfg(target_os = "linux")]
pub(crate) fn clear_desktop_credentials(ui: &MainWindow) {
    clear_market_credentials(ui);
}

/// Delay between clearing Slint's minimized flag and requesting minimize again; platform writes
/// take effect on the next event-loop turn.
const MINIMIZE_REARM: Duration = Duration::from_millis(1);

/// Re-arms Slint's minimize request for each press. Wayland cannot report restore through winit,
/// so the flag is cleared before setting it again on the next event-loop turn.
pub(crate) fn request_minimize(ui: &MainWindow) {
    ui.window().set_minimized(false);
    let weak = ui.as_weak();
    slint::Timer::single_shot(MINIMIZE_REARM, move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
}

fn describe_graphics_api(api: &slint::GraphicsAPI<'_>) -> String {
    match api {
        slint::GraphicsAPI::WGPU30 { device, .. } => {
            let info = device.adapter_info();
            format!("WGPU30 {:?}: {} ({})", info.backend, info.name, info.driver)
        }
        _ => "other".into(),
    }
}

fn artwork_wake(ui: &MainWindow) -> Arc<dyn Fn() + Send + Sync> {
    let pending = Arc::new(AtomicBool::new(false));
    let ui = ui.as_weak();
    Arc::new(move || {
        if pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let queued = Arc::clone(&pending);
        let ui = ui.clone();
        if slint::invoke_from_event_loop(move || {
            queued.store(false, Ordering::Release);
            if let Some(ui) = ui.upgrade() {
                ui.invoke_artwork_ready();
            }
        })
        .is_err()
        {
            pending.store(false, Ordering::Release);
        }
    })
}

fn subscribe(runtime: &Runtime, ui: &MainWindow) -> Subscription {
    let weak = ui.as_weak();
    runtime.subscribe(move || {
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_slices_changed();
            }
        });
    })
}

impl State {
    /// Applies changes published since the last read.
    fn pump(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let changes = self.subscription.changes();
        self.wakeups.set(self.wakeups.get() + 1);
        // The epochs come with the changes (read under the same lock), not from a later
        // snapshot, which may already include a publish this read did not apply.
        self.epochs.set(Epochs::from_changes(&changes));

        let mut dirty = changes.changed();
        {
            let mut slices = self.slices.borrow_mut();
            let mut delivered = self.delivered.get();
            for (index, id) in SliceId::ALL.into_iter().enumerate() {
                if dirty.contains(&id) {
                    delivered[index] += 1;
                }
            }
            if let Some(slice) = &changes.setup {
                let old = slices.setup.mode;
                if self.setup_selected.get().is_none() || self.setup_selected.get() == Some(old) {
                    self.setup_selected.set(Some(slice.mode));
                }
            }
            slices.apply(&changes);
            self.delivered.set(delivered);
        }
        reminders::whisper(self, &ui, changes.whisper.as_deref());
        self.absorb_outcomes(&changes.outcomes);
        self.pump_collection(&changes.outcomes, changes.outcomes_missed);

        // The graphics API arrives from a draw callback; show it when it first appears.
        let api = self.graphics_api.borrow().clone();
        let api_changed = *self.graphics_api_shown.borrow() != api;
        if api_changed {
            *self.graphics_api_shown.borrow_mut() = api;
            dirty.push(SliceId::Health);
        }
        self.refresh(&ui, &dirty);
    }

    fn absorb_outcomes(&self, outcomes: &[(IntentId, Outcome)]) {
        let mut intents = self.intents.borrow_mut();
        for (id, outcome) in outcomes {
            if self.absorb_market_outcome(*id, outcome) {
                continue;
            }
            let Some(label) = intents.get(id).copied() else {
                continue;
            };
            let text = match outcome {
                Outcome::Accepted => "started".to_owned(),
                Outcome::Done => "done".to_owned(),
                Outcome::Failed(error) => format!("failed, {error}"),
            };
            if outcome.is_final() {
                intents.remove(id);
            }
            if matches!(label, "DATA TRADE" | "DATA RECORD" | "DATA IMPORT") {
                data::record_outcome(self, label, outcome, &text);
                continue;
            }
            *self.last_intent.borrow_mut() = Some(format!("{label}: {text}"));
            if self.setup_pending.get() == Some(*id) {
                *self.setup_result.borrow_mut() = if matches!(outcome, Outcome::Accepted) {
                    format!("{label}: in progress")
                } else {
                    format!("{label}: {text}")
                };
                if outcome.is_final() {
                    self.setup_pending.set(None);
                    if label == "ACCESS MODE" && matches!(outcome, Outcome::Done) {
                        self.setup_selected
                            .set(Some(self.slices.borrow().setup.mode));
                    }
                }
            }
        }
    }

    /// Rebuilds pages that read a dirty slice, then refreshes shared status.
    fn refresh(&self, ui: &MainWindow, dirty: &[SliceId]) {
        let context = self.context();
        let slices = self.slices.borrow();
        let first = self.pages.row_count() == 0;
        self.autocomplete.borrow_mut().refresh(&slices);
        ui.set_collection_refresh_enabled(
            slices.collection.ownership_verified
                && slices.collection.inventory != runtime::collection::RefreshState::Running,
        );
        self.refresh_freshness(ui, &slices, context.now, first, dirty);
        for page in Page::ALL {
            if first
                || (page == Page::Diagnostics && ui.get_page() == page.index() as i32)
                || page.feeds().iter().any(|id| dirty.contains(id))
            {
                let data = view::page(page, &slices, &context);
                if page == Page::Timers
                    && ui.get_page() == Page::Timers.index() as i32
                    && self.circuit_art(&data)
                {
                    self.invalidate_artwork();
                }
                if first {
                    self.pages.push(data);
                } else {
                    self.pages.set_row_data(page.index(), data);
                }
            }
        }
        if ui.get_page() == Page::Timers.index() as i32
            && ui.get_arbitrations_open()
            && (first || dirty.contains(&SliceId::Arbitrations))
        {
            self.refresh_arbitrations(
                ui,
                &slices.arbitrations,
                i64::try_from(context.now).unwrap_or(0),
            );
        }
        if first || dirty.contains(&SliceId::Data) || dirty.contains(&SliceId::Setup) {
            data::refresh(ui, &slices, context.now);
            if slices.setup.mode != AccessMode::Full {
                self.data_art.borrow_mut().clear();
            }
            self.invalidate_artwork();
        }
        self.refresh_collection(ui, &slices, &context);
        self.refresh_mastery_helper_page(ui, &slices, context.now);
        self.refresh_relics_page(ui, &slices, context.now);
        self.refresh_overlay_scan(ui);
        ui.set_scan_result_visible(slices.overlay_scan.requested_at.is_some());
        self.refresh_rivens_page(ui, &slices, context.now);
        self.refresh_selling_page(ui, &slices, context.now);
        self.refresh_market(ui, &slices, context.now);
        self.refresh_public_listings(ui, &slices, context.now);
        let overall = view::overall(&slices.setup, &slices.health);
        self.refresh_setup(ui, &slices);
        ui.set_state_tone(overall.tone as i32);
        ui.set_state_name(overall.name.into());
        ui.set_state_detail(overall.detail.clone().into());
        ui.set_access_label(
            match slices.setup.mode {
                runtime::access::AccessMode::Companion => "Companion access",
                runtime::access::AccessMode::Overlay => "Overlay access",
                runtime::access::AccessMode::Full => "Full access",
            }
            .into(),
        );
        ui.set_game_label(
            match view::game_status(&slices.setup, &slices.health) {
                view::GameStatus::Running => "Game running",
                view::GameStatus::NotRunning => "Game not running",
                view::GameStatus::Unknown => "Game status unknown",
            }
            .into(),
        );
        let last_intent = self.last_intent.borrow();
        ui.set_footer_left(
            match (last_intent.as_deref(), overall.issue.as_deref()) {
                (Some(intent), Some(issue)) => format!("{intent} · {issue}"),
                (Some(intent), None) => intent.to_owned(),
                (None, Some(issue)) => issue.to_owned(),
                (None, None) => String::new(),
            }
            .into(),
        );
        #[cfg(feature = "live-checks")]
        self.refresh_live(ui);
    }

    fn refresh_ages(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.refresh(&ui, &SliceId::ALL);
    }

    fn set_scale(&self, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        self.scale.set(scale);
        #[cfg(feature = "live-checks")]
        if let Some(live) = &self.live {
            live.recorder.borrow_mut().note_scale(scale);
        }
        let Some(ui) = self.ui.upgrade() else { return };
        self.refresh(&ui, &[SliceId::Health]);
    }

    fn page_action(self: &Rc<Self>, index: usize) {
        match Page::from_index(index) {
            Some(Page::Setup) => {
                let id = self.runtime.dispatch(AccessIntent::RecheckMemoryAccess);
                self.intents
                    .borrow_mut()
                    .insert(id, view::RECHECK_MEMORY_ACCESS);
                *self.last_intent.borrow_mut() =
                    Some(format!("{}: sent", view::RECHECK_MEMORY_ACCESS));
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_footer_left(format!("{}: SENT", view::RECHECK_MEMORY_ACCESS).into());
                }
            }
            Some(Page::Timers) => {
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_arbitrations_open(true);
                    self.refresh_arbitrations(
                        &ui,
                        &self.slices.borrow().arbitrations,
                        i64::try_from(platform::unix_now().unwrap_or(0)).unwrap_or(0),
                    );
                    let weak = Rc::downgrade(self);
                    self.arbitrations_timer.start(
                        slint::TimerMode::Repeated,
                        Duration::from_secs(1),
                        move || {
                            if let Some(state) = weak.upgrade() {
                                state.tick_arbitrations();
                            }
                        },
                    );
                }
            }
            Some(Page::Diagnostics) => self.collect_report(),
            Some(page) => tracing::debug!(page = page.slug(), "page has no action"),
            None => {}
        }
    }
}

impl Shell {
    /// Builds the window and subscribes to the runtime; select the renderer first.
    pub fn new(runtime: Runtime, options: ShellOptions) -> Result<Self, slint::PlatformError> {
        #[cfg(windows)]
        crate::fonts::add_symbol_fallback();
        let ui = MainWindow::new()?;
        crate::selling::init(&ui);

        let subscription = subscribe(&runtime, &ui);
        let last_whisper = runtime.snapshot().slices.whisper.sequence;

        let pages = Rc::new(VecModel::<PageData>::default());
        ui.set_pages(ModelRc::from(Rc::clone(&pages)));
        Self::configure_initial_page(&ui, &options);

        #[cfg(feature = "live-checks")]
        let live = live::init(&ui, options.live_check.clone());

        let artwork_directory = if options.artwork {
            options.paths.as_ref().map(Paths::thumbnails_dir)
        } else {
            None
        };
        let artwork_wake = artwork_wake(&ui);
        let graphics_api = Rc::new(RefCell::new(None));
        let inventory = selling::InventoryState::load(options.paths.as_ref());
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        let state = Rc::new(State {
            ui: ui.as_weak(),
            autocomplete: RefCell::default(),
            runtime,
            subscription,
            slices: RefCell::new(Slices::default()),
            delivered: Cell::new([0; SliceId::ALL.len()]),
            last_whisper: Cell::new(last_whisper),
            epochs: Cell::new(Epochs::default()),
            wakeups: Cell::new(0),
            pages,
            freshness_statuses: RefCell::new(None),
            intents: RefCell::new(HashMap::new()),
            last_intent: RefCell::new(None),
            setup_selected: Cell::new(None),
            setup_pending: Cell::new(None),
            setup_result: RefCell::new(String::new()),
            setup_result_target: Cell::new(setup::ResultTarget::None),
            clear_storage: Cell::new(None),
            allow_storage_clear: options.allow_storage_clear,
            paths: options.paths,
            models: RefCell::new(ModelCheck::Unchecked),
            report_busy: Cell::new(false),
            report_result: RefCell::new(String::new()),
            about: options.about,
            selection: options.selection,
            scale: Cell::new(ui.window().scale_factor()),
            graphics_api: Rc::clone(&graphics_api),
            graphics_api_shown: RefCell::new(None),
            #[cfg(feature = "live-checks")]
            notifier: Cell::new(NotifierState::Pending),
            #[cfg(feature = "live-checks")]
            live,
            reminders: RefCell::new(reminders::Reminders::default()),
            circuit_artwork: RefCell::default(),
            arbitrations: RefCell::new(arbitrations::ArbitrationView::default()),
            arbitrations_timer: slint::Timer::default(),
            data_art: RefCell::new(data::art::Artwork::new(
                artwork_directory.clone(),
                artwork_wake.clone(),
            )),
            collection: RefCell::new(CollectionView::with_artwork_wake(
                artwork_directory,
                artwork_wake,
            )),
            crafting: RefCell::new(crafting::CraftView::default()),
            collection_geometry: Cell::new((0.0, 0.0, 0.0)),
            artwork_timer: slint::Timer::default(),
            startup: RefCell::new(None),
            collection_query: RefCell::new(CollectionQuery {
                catalogue: true,
                ..CollectionQuery::default()
            }),
            collection_pending: Cell::new(None),
            foundry_query: RefCell::new(CollectionQuery {
                catalogue: true,
                ..CollectionQuery::default()
            }),
            mastery_helper: mastery_helper::HelperState::default(),
            selling_query: RefCell::new(SellingQuery::default()),
            selling_page: Cell::new(1),
            inventory: RefCell::new(inventory),
            market: RefCell::new(MarketUiState::default()),
            public_listings: RefCell::default(),
            composer: RefCell::default(),
            buy: RefCell::default(),
            market_visible_books: RefCell::default(),
            market_book_requests: RefCell::default(),
            relic_browser: RefCell::new(crate::relic_browser::RelicBrowserView::default()),
            relic_browser_search: RefCell::new(String::new()),
            relic_browser_page: Cell::new(0),
            relic_browser_owned_choice: Cell::new(None),
            relic_query: RefCell::new(runtime::relics::Query {
                owned_only: true,
                ..Default::default()
            }),
            relic_page: Cell::new(0),
            relic_had_holdings: Cell::new(false),
            riven_query: RefCell::new(runtime::rivens::RivensQuery::default()),
            riven_page: Cell::new(0),
        });
        #[cfg(feature = "live-checks")]
        if let Some(live) = &state.live {
            live.recorder.borrow_mut().note_scale(state.scale.get());
        }

        Self::wire_views(&ui, &state);
        reminders::wire(&state);

        Self::wire_notifier(&ui, &state, &graphics_api);
        let (ages, timer_overview) = Self::start_timers(&state);

        Self::initialize(&ui, &state);
        Ok(Self {
            ui,
            state,
            _ages: ages,
            _timer_overview: timer_overview,
        })
    }

    fn configure_initial_page(ui: &MainWindow, options: &ShellOptions) {
        let (page, market_orders) = (options.page, options.market_orders);
        #[cfg(feature = "live-checks")]
        let (page, market_orders) = match options.live_check.as_ref().map(|live| live.kind) {
            Some(crate::livecheck::CheckKind::Selling) => (Page::Market, false),
            Some(crate::livecheck::CheckKind::Market) => (Page::Market, true),
            _ => (page, market_orders),
        };
        ui.set_page(page.index() as i32);
        ui.set_market_show_orders(market_orders);
    }

    fn initialize(ui: &MainWindow, state: &Rc<State>) {
        // Opt into the catalogue union before absorbing the runtime's default query.
        state.send_collection_query(CollectionQuery {
            catalogue: true,
            ..CollectionQuery::default()
        });
        state.pump();
        if ui.get_page() == Page::Market.index() as i32 {
            state.market_action(crate::MarketAction::RefreshStatus);
            state.open_market_view(ui);
        }
        if state.paths.is_some() {
            state.recheck_models();
        }
    }

    fn wire_views(ui: &MainWindow, state: &Rc<State>) {
        autocomplete::wire(ui, state);
        Self::wire_common(ui, state);
        arbitrations::wire(ui, state);
        diagnostics::wire(ui, state);
        data::wire(ui, state);
        turnover::wire(ui, state);
        Self::wire_dashboard(ui, state);
        selling::wire(ui, state);
        relics::wire(ui, state);
        relic_browser::wire(ui, state);
        rivens::wire(ui, state);
        market::wire(ui, state);
        market_listings::wire(ui, state);
        collection::wire(ui, state);
        crafting::wire(ui, state);
        mastery_helper::wire(ui, state);
        setup::wire(ui, state);
        Self::wire_page_changed(ui, state);
        #[cfg(feature = "live-checks")]
        live::wire(ui, state);
    }

    fn wire_dashboard(ui: &MainWindow, state: &Rc<State>) {
        column_preferences::wire(ui, state);
        ui.on_dashboard_toggle({
            let weak = Rc::downgrade(state);
            move |index| {
                if let Some(state) = weak.upgrade()
                    && let Some(ui) = state.ui.upgrade()
                    && (0..17).contains(&index)
                {
                    ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
                }
            }
        });
        ui.on_dashboard_more({
            let weak = Rc::downgrade(state);
            move |index| {
                if let Some(state) = weak.upgrade()
                    && let Some(ui) = state.ui.upgrade()
                    && (0..17).contains(&index)
                {
                    ui.set_dashboard_all(ui.get_dashboard_all() ^ (1 << index));
                }
            }
        });
    }

    fn wire_notifier(
        ui: &MainWindow,
        state: &Rc<State>,
        graphics_api: &Rc<RefCell<Option<String>>>,
    ) {
        // The rendering notifier reports the graphics API (the software renderer refuses one).
        let notified = Rc::clone(graphics_api);
        let wake = ui.as_weak();
        let result = ui
            .window()
            .set_rendering_notifier(move |rendering_state, api| {
                if matches!(rendering_state, slint::RenderingState::RenderingSetup) {
                    *notified.borrow_mut() = Some(describe_graphics_api(api));
                    let wake = wake.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = wake.upgrade() {
                            ui.invoke_slices_changed();
                        }
                    });
                }
            });
        #[cfg(feature = "live-checks")]
        state.notifier.set(match result {
            Ok(()) => NotifierState::Supported,
            Err(slint::SetRenderingNotifierError::Unsupported) => NotifierState::Unsupported,
            Err(_) => NotifierState::Error,
        });
        #[cfg(not(feature = "live-checks"))]
        let _ = (result, state);
    }

    fn start_timers(state: &Rc<State>) -> (slint::Timer, slint::Timer) {
        let ages = slint::Timer::default();
        let weak = Rc::downgrade(state);
        ages.start(slint::TimerMode::Repeated, AGE_REFRESH, move || {
            if let Some(state) = weak.upgrade() {
                state.refresh_ages();
            }
        });

        (ages, timers::start(state))
    }

    fn wire_common(ui: &MainWindow, state: &Rc<State>) {
        let weak = Rc::downgrade(state);
        ui.on_artwork_ready(move || {
            if let Some(state) = weak.upgrade() {
                state.refresh_artwork();
            }
        });
        let weak = Rc::downgrade(state);
        ui.on_artwork_view_changed(move || {
            if let Some(state) = weak.upgrade() {
                state.invalidate_artwork();
            }
        });
        let weak = Rc::downgrade(state);
        ui.on_slices_changed(move || {
            if let Some(state) = weak.upgrade() {
                state.pump();
            }
        });
        let weak = Rc::downgrade(state);
        ui.on_page_action(move |index| {
            if let Some(state) = weak.upgrade() {
                state.page_action(usize::try_from(index).unwrap_or(usize::MAX));
            }
        });
        let weak = Rc::downgrade(state);
        ui.on_scale_changed(move |scale| {
            if let Some(state) = weak.upgrade() {
                state.set_scale(scale);
            }
        });
        let window = ui.as_weak();
        ui.on_minimize_clicked(move || {
            if let Some(ui) = window.upgrade() {
                request_minimize(&ui);
            }
        });
        let window = ui.as_weak();
        ui.on_close_clicked(move || {
            if let Some(ui) = window.upgrade() {
                clear_market_credentials(&ui);
                let _ = ui.hide();
            }
        });
        let window = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = window.upgrade() {
                clear_market_credentials(&ui);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    fn wire_page_changed(ui: &MainWindow, state: &Rc<State>) {
        let window = ui.as_weak();
        ui.on_open_destination(move |slug| {
            if let Some(ui) = window.upgrade()
                && let Some(page) = Page::from_slug(&slug)
            {
                ui.set_page(page.index() as i32);
            }
        });
        let weak = Rc::downgrade(state);
        ui.on_page_changed(move |index| {
            let Some(state) = weak.upgrade() else { return };
            if let Some(ui) = state.ui.upgrade() {
                state.set_market_visible_books(Vec::new());
                state.close_public_listings(&ui);
                if index == Page::Collection.index() as i32 && ui.get_mastery_helper_open() {
                    state.mastery_helper.restore_expansion(&ui);
                }
                // A Foundry recipe stays selected while Relics Browse, reached from it, is open.
                if state.crafting.borrow().return_pending() && index != Page::Relics.index() as i32
                {
                    state.crafting.borrow_mut().clear_return();
                    state.mastery_helper.relic_target.borrow_mut().take();
                }
                let foundry_return = state.crafting.borrow().return_pending();
                if ui.get_mastery_helper_return_available()
                    && index != state.mastery_helper.return_destination.get()
                    && !(foundry_return && index == Page::Relics.index() as i32)
                {
                    ui.set_mastery_helper_return_available(false);
                    state.mastery_helper.relic_target.borrow_mut().take();
                    state.mastery_helper.return_item.borrow_mut().take();
                } else if !ui.get_mastery_helper_return_available()
                    && index != Page::Collection.index() as i32
                {
                    state.mastery_helper.return_item.borrow_mut().take();
                }
                if index != Page::Foundry.index() as i32 {
                    if !foundry_return {
                        state.crafting.borrow_mut().close();
                    }
                    ui.set_craft_tree_open(false);
                    ui.set_craft_tree(ModelRc::default());
                }
                state.sync_return_origin(&ui);
                if index != Page::Timers.index() as i32 {
                    ui.set_arbitrations_open(false);
                    state.arbitrations_timer.stop();
                }
                if index == Page::Market.index() as i32 {
                    state.market_action(crate::MarketAction::RefreshStatus);
                    state.open_market_view(&ui);
                } else {
                    clear_market_credentials(&ui);
                    ui.set_market_account_open(false);
                }
            }
            if (index == Page::Relics.index() as i32
                || index == Page::Rivens.index() as i32
                || index == Page::Diagnostics.index() as i32)
                && let Some(ui) = state.ui.upgrade()
            {
                state.refresh(&ui, &[]);
            }
            if index == Page::Collection.index() as i32 || index == Page::Foundry.index() as i32 {
                if let Some(ui) = state.ui.upgrade() {
                    state.refresh(&ui, &[]);
                }
            } else {
                state.collection.borrow_mut().clear();
                if let Some(ui) = state.ui.upgrade() {
                    ui.set_collection_cards(ModelRc::default());
                }
                state.collection_geometry.set((0.0, 0.0, 0.0));
                if let Some(ui) = state.ui.upgrade() {
                    state.refresh_collection(&ui, &state.slices.borrow(), &state.context());
                }
            }
            if index != Page::Relics.index() as i32 {
                state
                    .collection
                    .borrow_mut()
                    .set_relic_wanted(Default::default());
            }
            #[cfg(feature = "live-checks")]
            let Some(live) = &state.live else { return };
            #[cfg(feature = "live-checks")]
            let name = usize::try_from(index)
                .ok()
                .and_then(Page::from_index)
                .map_or("live_check", Page::slug);
            #[cfg(feature = "live-checks")]
            live.recorder.borrow_mut().note_page(name);
        });
    }

    #[cfg(test)]
    pub(crate) fn set_test_loader(&self, loader: Box<dyn crate::collection::ArtLoader>) {
        self.state.collection.borrow_mut().set_test_loader(loader);
    }

    pub(crate) fn clear_storage(&self) -> Option<crate::storage::ClearStorage> {
        self.state.clear_storage.get()
    }

    pub fn window(&self) -> &MainWindow {
        &self.ui
    }

    pub fn pump(&self) {
        self.state.pump();
    }

    pub fn wakeups(&self) -> u64 {
        self.state.wakeups.get()
    }

    pub fn slices(&self) -> Slices {
        self.state.slices.borrow().clone()
    }

    pub fn page_data(&self, page: Page) -> Option<PageData> {
        self.state.pages.row_data(page.index())
    }

    pub fn run(&self) -> Result<(), slint::PlatformError> {
        self.ui.run()
    }

    #[cfg(feature = "live-checks")]
    pub fn save_live_result(&self) -> Option<std::io::Result<PathBuf>> {
        self.state.save_live_result(&self.ui)
    }

    #[cfg(feature = "live-checks")]
    pub fn live_result(&self) -> Option<LiveResult> {
        self.state.live_result(&self.ui)
    }
}
