//! Pure projections from runtime slices to Slint page data; tests need no display platform.

use runtime::access::{AccessMode, SetupSlice};
use runtime::collection::{PERSISTED_FAILURE, RefreshState};
use runtime::{BackendHealth, Changes, HealthSlice, HealthState, SliceId, Slices};
use slint::{ModelRc, SharedString, VecModel};
use warframe_acquisition::CatalogLoadSource;

use crate::{PageData, SectionData, Stat};

#[path = "freshness.rs"]
pub(crate) mod freshness;
#[path = "rewards.rs"]
mod rewards;
#[path = "timers.rs"]
mod timers;

pub(crate) fn page_range(
    total: usize,
    page: usize,
    page_size: usize,
    singular: &str,
    plural: &str,
) -> String {
    let pages = total.div_ceil(page_size);
    if pages <= 1 {
        return format!("{total} {}", if total == 1 { singular } else { plural });
    }
    let first = page * page_size + 1;
    let last = ((page + 1) * page_size).min(total);
    format!("{first}–{last} of {total} · Page {} of {pages}", page + 1)
}

/// Tone values shared with `Tokens.tone` in `ui/tokens.slint`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tone {
    Plain = 0,
    Dim = 1,
    Gold = 2,
    Oxblood = 3,
    Bright = 4,
}

#[path = "page.rs"]
mod page_def;
pub use page_def::Page;

pub fn slice_name(id: SliceId) -> &'static str {
    match id {
        SliceId::Setup => "setup",
        SliceId::Collection => "collection",
        SliceId::Selling => "selling",
        SliceId::Mastery => "mastery",
        SliceId::Reward => "reward",
        SliceId::Kiosk => "kiosk",
        SliceId::Market => "market",
        SliceId::Health => "health",
        SliceId::Worldstate => "worldstate",
        SliceId::Arbitrations => "arbitrations",
        SliceId::Rivens => "rivens",
        SliceId::RivenCycle => "riven_cycle",
        SliceId::RivenChat => "riven_chat",
        SliceId::OverlayScan => "overlay_scan",
        SliceId::OverlayScanStatus => "overlay_scan_status",
    }
}

/// The epoch of every slice as of the window's last read, copied out of the [`Changes`] that read
/// returned: the same instant the slices it applied came from, never a later one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Epochs([u64; SliceId::ALL.len()]);

impl Epochs {
    pub fn from_changes(changes: &Changes) -> Self {
        let mut epochs = [0; SliceId::ALL.len()];
        for (slot, id) in epochs.iter_mut().zip(SliceId::ALL) {
            *slot = changes.epoch(id).get();
        }
        Self(epochs)
    }

    pub fn get(&self, id: SliceId) -> u64 {
        self.0[SliceId::ALL
            .iter()
            .position(|candidate| *candidate == id)
            .expect("every slice is in ALL")]
    }
}

#[derive(Clone, Debug, Default)]
pub struct About {
    pub version: String,
    pub renderer: String,
    pub logs_dir: String,
    pub data_dir: String,
    pub session: String,
}

#[derive(Clone, Debug, Default)]
pub struct ViewContext {
    pub now: u64,
    pub epochs: Epochs,
    pub delivered: [u64; SliceId::ALL.len()],
    pub wakeups: u64,
    pub scale: f32,
    pub about: About,
    pub models: ModelCheck,
    pub report_result: String,
    pub report_busy: bool,
    /// Background artwork download progress; `None` when downloads are disabled.
    pub artwork_cache: Option<String>,
}

/// The local preflight outcome. Its detail is never included in a report.
#[derive(Clone, Debug, Default)]
pub enum ModelCheck {
    #[default]
    Unchecked,
    Checking,
    Ready,
    Unavailable(String),
}

impl ModelCheck {
    pub fn report_status(&self) -> crate::report::Models {
        match self {
            Self::Unchecked => crate::report::Models::Unchecked,
            Self::Checking => crate::report::Models::Checking,
            Self::Ready => crate::report::Models::Ready,
            Self::Unavailable(_) => crate::report::Models::Unavailable,
        }
    }
}

fn model_stat(check: &ModelCheck) -> Stat {
    match check {
        ModelCheck::Unchecked => stat("OCR MODELS", "not checked", Tone::Dim),
        ModelCheck::Checking => stat("OCR MODELS", "checking…", Tone::Dim),
        ModelCheck::Ready => stat("OCR MODELS", "ready", Tone::Bright),
        ModelCheck::Unavailable(detail) => stat(
            "OCR MODELS",
            format!("unavailable: {detail}"),
            Tone::Oxblood,
        ),
    }
}

fn capture_stat(slices: &Slices, now: u64) -> Stat {
    if !slices.setup.mode.policy().capture_screen {
        return stat(
            "CAPTURE",
            "OFF — select Overlay or Full in Settings to enable screen capture",
            Tone::Dim,
        );
    }
    let row = &slices.health.capture;
    if row.state == HealthState::Idle {
        stat(
            "CAPTURE",
            format!(
                "{} — availability has not been verified; reader errors appear below after a reward or kiosk read",
                health_value(row, now)
            ),
            Tone::Dim,
        )
    } else {
        health_stat("CAPTURE", row, now)
    }
}

fn stat(label: &str, value: impl Into<String>, tone: Tone) -> Stat {
    Stat {
        label: label.into(),
        value: SharedString::from(value.into()),
        tone: tone as i32,
        ..Default::default()
    }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn section(title: &str, rows: Vec<Stat>) -> SectionData {
    let limit = if title == "CYCLES" { 6 } else { 4 };
    let preview = model(rows.iter().take(limit).cloned().collect());
    SectionData {
        title: title.into(),
        rows: model(rows),
        preview,
        ..Default::default()
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

pub use runtime::presentation::age;

pub fn health_name(state: HealthState) -> &'static str {
    match state {
        HealthState::Ready => "READY",
        HealthState::Idle => "IDLE",
        HealthState::Degraded => "DEGRADED",
        HealthState::Failed => "FAILED",
        HealthState::Off => "OFF",
    }
}

pub fn health_tone(state: HealthState) -> Tone {
    match state {
        HealthState::Ready => Tone::Bright,
        HealthState::Idle | HealthState::Off => Tone::Dim,
        HealthState::Degraded => Tone::Gold,
        HealthState::Failed => Tone::Oxblood,
    }
}

fn health_value(row: &BackendHealth, now: u64) -> String {
    let mut value = health_name(row.state).to_owned();
    if !row.message.is_empty() {
        value.push_str(": ");
        value.push_str(&row.message);
    }
    if let Some(at) = row.last_success {
        value.push_str(&format!(" (last success {} ago)", age(now, at)));
    }
    value
}

fn health_stat(label: &str, row: &BackendHealth, now: u64) -> Stat {
    stat(label, health_value(row, now), health_tone(row.state))
}

/// Title-bar state, led by the worst backend row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overall {
    pub tone: Tone,
    pub name: &'static str,
    pub detail: String,
    pub issue: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GameStatus {
    Unknown,
    Running,
    NotRunning,
}

impl GameStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Running => "RUNNING",
            Self::NotRunning => "NOT RUNNING",
        }
    }
}

pub fn game_status(setup: &SetupSlice, health: &HealthSlice) -> GameStatus {
    if !setup.mode.policy().observe_process_presence || !health.game_presence_observed {
        GameStatus::Unknown
    } else if health.game_running {
        GameStatus::Running
    } else {
        GameStatus::NotRunning
    }
}

pub fn overall(setup: &SetupSlice, health: &HealthSlice) -> Overall {
    let rows = health.rows();
    let worst = |state: HealthState| rows.iter().find(|(_, _, row)| row.state == state);
    let (tone, name, culprit) = if let Some((_, label, row)) = worst(HealthState::Failed) {
        (Tone::Oxblood, "FAILED", Some((*label, *row)))
    } else if let Some((_, label, row)) = worst(HealthState::Degraded) {
        (Tone::Gold, "DEGRADED", Some((*label, *row)))
    } else if worst(HealthState::Ready).is_some() {
        (Tone::Bright, "READY", None)
    } else {
        (Tone::Dim, "IDLE", None)
    };
    let mut detail = format!(
        "{} ACCESS · GAME {}",
        setup.mode.as_str().to_uppercase(),
        game_status(setup, health).label()
    );
    let issue = culprit.map(|(label, row)| format!("{label}: {}", row.message));
    if let Some(issue) = &issue {
        detail.push_str(&format!(" · {issue}"));
    }
    Overall {
        tone,
        name,
        detail,
        issue,
    }
}

fn register(feeds: &[SliceId], context: &ViewContext) -> String {
    let mut line = String::from("SLICES");
    for id in feeds {
        line.push_str(&format!(
            "  {} e{}",
            slice_name(*id).to_uppercase(),
            context.epochs.get(*id)
        ));
    }
    line
}

fn page_data(
    page: Page,
    context: &ViewContext,
    note: &str,
    badge: String,
    figures: Vec<Stat>,
    sections: Vec<SectionData>,
) -> PageData {
    PageData {
        route: page.slug().into(),
        title: page.title().into(),
        register: register(page.feeds(), context).into(),
        note: note.into(),
        badge: badge.into(),
        figures: model(figures),
        sections: model(sections),
        action: SharedString::new(),
        secondary_action: SharedString::new(),
        tertiary_action: SharedString::new(),
        rewards_action: crate::RewardsAction::None,
        timer_next: crate::TimerNext::default(),
    }
}

fn refresh_name(state: RefreshState) -> &'static str {
    match state {
        RefreshState::Idle => "idle",
        RefreshState::Running => "reading",
        RefreshState::Failed => "failed",
    }
}

fn page_rivens(slices: &Slices, context: &ViewContext) -> PageData {
    let collection = &slices.collection;
    let rivens = &slices.rivens;
    page_data(
        Page::Rivens,
        context,
        "Owned Rivens are available after a Full inventory read.",
        String::new(),
        vec![
            stat("RIVENS", rivens.total.to_string(), Tone::Plain),
            stat("REVEALED", rivens.revealed.len().to_string(), Tone::Plain),
            stat(
                "UNREADABLE",
                rivens.unreadable.len().to_string(),
                Tone::Plain,
            ),
            stat(
                "INVENTORY",
                if collection.ownership_verified {
                    "READABLE"
                } else {
                    "NOT READ"
                },
                if collection.ownership_verified {
                    Tone::Bright
                } else {
                    Tone::Dim
                },
            ),
        ],
        vec![section(
            "ACCESS",
            vec![
                stat(
                    "MODE",
                    slices.setup.mode.as_str().to_uppercase(),
                    Tone::Plain,
                ),
                stat(
                    "INVENTORY READ",
                    refresh_name(collection.inventory),
                    Tone::Plain,
                ),
            ],
        )],
    )
}

fn page_relics(slices: &Slices, context: &ViewContext) -> PageData {
    let collection = &slices.collection;
    let catalogue = match &collection.relic_catalog {
        Some(read) => {
            let source = match read.source {
                CatalogLoadSource::Network => "downloaded",
                CatalogLoadSource::StaleCache => "stale cache",
            };
            (
                format!("{source}, {} ago", age(context.now, read.fetched_unix)),
                Tone::Bright,
            )
        }
        None => ("not loaded".to_owned(), Tone::Dim),
    };
    page_data(
        Page::Relics,
        context,
        "Expected reward value by relic refinement.",
        String::new(),
        vec![
            stat(
                "RELIC CATALOGUE",
                if collection.relic_catalog.is_some() {
                    "LOADED"
                } else {
                    "NOT LOADED"
                },
                catalogue.1,
            ),
            stat(
                "PRICED ROWS",
                collection.totals.priced.to_string(),
                Tone::Plain,
            ),
        ],
        vec![section(
            "SOURCES",
            vec![
                stat("RELIC CATALOGUE", catalogue.0, catalogue.1),
                health_stat("CATALOGUE", &slices.health.catalog, context.now),
                health_stat("PRICES", &slices.health.prices, context.now),
            ],
        )],
    )
}

fn page_timers(slices: &Slices, context: &ViewContext) -> PageData {
    timers::page_timers(&slices.worldstate, &slices.arbitrations, context)
}

pub const RECHECK_MEMORY_ACCESS: &str = "RECHECK MEMORY ACCESS";

fn page_setup(slices: &Slices, context: &ViewContext) -> PageData {
    let setup = &slices.setup;
    let health = &slices.health;
    let policy = setup.mode.policy();
    let mode_tone = match setup.mode {
        AccessMode::Companion => Tone::Dim,
        AccessMode::Overlay => Tone::Plain,
        AccessMode::Full => Tone::Gold,
    };
    let figures = vec![
        stat("ACCESS MODE", setup.mode.as_str().to_uppercase(), mode_tone),
        stat(
            "CONFIGURED",
            if setup.configured { "YES" } else { "NOT YET" },
            if setup.configured {
                Tone::Bright
            } else {
                Tone::Dim
            },
        ),
        stat(
            "MASTERY MARKS",
            if setup.preferences.mastery_marks {
                "ON"
            } else {
                "OFF"
            },
            Tone::Plain,
        ),
    ];
    let mut access = vec![
        stat(
            "OBSERVE THE PROCESS",
            yes_no(policy.observe_process_presence),
            Tone::Plain,
        ),
        stat("READ EE.LOG", yes_no(policy.observe_ee_log), Tone::Plain),
        stat(
            "CAPTURE THE SCREEN",
            yes_no(policy.capture_screen),
            Tone::Plain,
        ),
        stat("DRAW OVERLAYS", yes_no(policy.show_overlays), Tone::Plain),
        stat(
            "READ PROCESS MEMORY",
            yes_no(policy.read_process_memory),
            Tone::Plain,
        ),
        stat(
            "ACQUIRE THE INVENTORY",
            yes_no(policy.acquire_inventory),
            Tone::Plain,
        ),
    ];
    if let Some(note) = &setup.note {
        access.insert(0, stat("NOTE", note.clone(), Tone::Gold));
    }
    let mut memory = vec![health_stat(
        "MEMORY ACCESS",
        &health.memory_access,
        context.now,
    )];
    if let Some(fix) = &health.memory_fix {
        if let Some(scope) = fix.scope {
            memory.push(stat("PTRACE SCOPE", scope.to_string(), Tone::Plain));
        }
        for (position, option) in fix.options.iter().enumerate() {
            let mut text = option.summary.clone();
            for command in &option.commands {
                text.push_str("\n  ");
                text.push_str(command);
            }
            memory.push(stat(&format!("FIX {}", position + 1), text, Tone::Gold));
        }
        memory.push(stat("TRADE-OFF", fix.trade_off.clone(), Tone::Dim));
    }
    page_data(
        Page::Setup,
        context,
        "Review the access mode and current health, then confirm any changes.",
        String::new(),
        figures,
        vec![
            section("ACCESS", access),
            section(
                "CAPTURE",
                vec![
                    if health.capture.state == HealthState::Idle {
                        stat(
                            "CAPTURE STATUS",
                            format!(
                                "{} — availability has not been verified",
                                health_value(&health.capture, context.now)
                            ),
                            Tone::Dim,
                        )
                    } else {
                        health_stat("CAPTURE STATUS", &health.capture, context.now)
                    },
                    health_stat("REWARD READER", &health.rewards, context.now),
                    health_stat("KIOSK READER", &health.kiosk, context.now),
                ],
            ),
            section("GAME MEMORY", memory),
            section(
                "PROTON LOG",
                vec![stat(
                    "STEAM LAUNCH OPTIONS",
                    "In Steam, open Warframe Properties → General → Launch Options and enter: PROTON_LOG=1 %command%",
                    Tone::Plain,
                )],
            ),
        ],
    )
}

fn diagnostics_issues(slices: &Slices, context: &ViewContext) -> Vec<Stat> {
    let health = &slices.health;
    let mut issues = freshness::issues(slices, context.now);
    for (_, label, row) in health.rows() {
        // Capture is prohibited in Companion even if an old observation remains in the slice.
        if label == "CAPTURE" && !slices.setup.mode.policy().capture_screen {
            continue;
        }
        if matches!(row.state, HealthState::Failed | HealthState::Degraded) {
            // Source and backend health can publish the same error. Only fold records
            // when the reason matches; unrelated backend failures remain visible.
            let matched = |dataset_label: &str, error: Option<&str>, backend_is_exact: bool| {
                error.is_some_and(|error| {
                    !error.is_empty()
                        && (row.message == error
                            || (!backend_is_exact && row.message.ends_with(&format!(": {error}"))))
                        && issues.iter().any(|(_, issue)| issue.label == dataset_label)
                })
            };
            // Restored attempts carry only a generic marker rather than a reason. Match it
            // only to a failed, reasonless dataset of the same source.
            let persisted = |dataset_label: &str, data: &runtime::collection::DatasetFreshness| {
                data.failed
                    && data.failure_reason.is_none()
                    && issues.iter().any(|(_, issue)| issue.label == dataset_label)
            };
            let represented = match label {
                "RIVEN EXPORT" => matched(label, slices.rivens.export.error.as_deref(), false),
                "RIVEN SHEET" => matched(label, slices.rivens.sheet.error.as_deref(), false),
                "CATALOGUE" => {
                    matched(
                        "ITEM CATALOGUE",
                        slices
                            .collection
                            .catalog_freshness
                            .failure_reason
                            .as_deref(),
                        true,
                    ) || (row.message == PERSISTED_FAILURE
                        && persisted("ITEM CATALOGUE", &slices.collection.catalog_freshness))
                        || ((row.message.starts_with("Relic catalogue unavailable:")
                            || row.message.contains("; relic catalogue unavailable:"))
                            && matched(
                                "RELICS",
                                slices.collection.relic_freshness.failure_reason.as_deref(),
                                false,
                            ))
                        || ((row.message
                            == format!("Relic catalogue unavailable: {PERSISTED_FAILURE}")
                            || row.message.ends_with(&format!(
                                "; relic catalogue unavailable: {PERSISTED_FAILURE}"
                            )))
                            && persisted("RELICS", &slices.collection.relic_freshness))
                }
                "PRICES" => {
                    matched(
                        "BULK PLATINUM",
                        slices.collection.prices_freshness.failure_reason.as_deref(),
                        true,
                    ) || (row.message == PERSISTED_FAILURE
                        && persisted("BULK PLATINUM", &slices.collection.prices_freshness))
                }
                _ => false,
            };
            if !represented {
                issues.push((row.state, health_stat(label, row, context.now)));
            }
        }
    }
    if matches!(context.models, ModelCheck::Unavailable(_)) {
        issues.push((HealthState::Failed, model_stat(&context.models)));
    }
    // Failed sources always precede degraded or stale-but-usable sources.
    issues.sort_by_key(|(state, _)| if *state == HealthState::Failed { 0 } else { 1 });
    issues.into_iter().map(|(_, row)| row).collect()
}

fn page_diagnostics(slices: &Slices, context: &ViewContext) -> PageData {
    let health = &slices.health;
    let overall = overall(&slices.setup, health);
    let figures = vec![
        stat("BACKEND HEALTH", overall.name, overall.tone),
        stat(
            "ACCESS MODE",
            slices.setup.mode.as_str().to_uppercase(),
            Tone::Plain,
        ),
        stat(
            "GAME",
            game_status(&slices.setup, health).label(),
            Tone::Plain,
        ),
    ];
    let mut backends: Vec<_> = health
        .rows()
        .into_iter()
        .map(|(_, label, row)| {
            if label == "CAPTURE" {
                capture_stat(slices, context.now)
            } else {
                health_stat(label, row, context.now)
            }
        })
        .collect();
    if slices.setup.mode.policy().capture_screen
        && let Some(portal) = &health.portal_capture
    {
        backends.push(health_stat(
            "SCREEN SHARING (CHANGE IN SETTINGS)",
            portal,
            context.now,
        ));
    }
    backends.push(model_stat(&context.models));
    let mut sections = Vec::new();
    let issues = diagnostics_issues(slices, context);
    if !issues.is_empty() {
        sections.push(section("ISSUES", issues));
    }
    let (dataset_rows, dataset_metadata): (Vec<_>, Vec<_>) =
        freshness::rows(slices, context.now).into_iter().unzip();
    let mut dataset_section = section("DATASETS", dataset_rows);
    dataset_section.datasets = model(dataset_metadata);
    sections.push(dataset_section);
    if let Some(artwork) = &context.artwork_cache {
        sections.push(section(
            "ARTWORK",
            vec![stat("ARTWORK CACHE", artwork.clone(), Tone::Plain)],
        ));
    }
    sections.push(section("BACKENDS", backends));
    if !health.acquisition_stages.is_empty() {
        let mut history = vec![stat(
            "SCOPE",
            if slices.setup.mode.policy().acquire_inventory {
                "Historical result from the last inventory read"
            } else {
                "Historical result from the last inventory read · current access mode does not allow inventory reads"
            },
            Tone::Dim,
        )];
        history.extend(health.acquisition_stages.iter().map(|stage| {
            let mut text = health_name(stage.state).to_owned();
            if !stage.message.is_empty() {
                text.push_str(": ");
                text.push_str(&stage.message);
            }
            stat(
                &stage.stage.replace('_', " ").to_uppercase(),
                text,
                health_tone(stage.state),
            )
        }));
        sections.push(section("LAST INVENTORY READ", history));
    }
    let mut slice_rows = vec![
        stat("RENDERER", context.about.renderer.clone(), Tone::Plain),
        stat("WAKE-UPS", context.wakeups.to_string(), Tone::Plain),
    ];
    slice_rows.extend(SliceId::ALL.into_iter().enumerate().map(|(index, id)| {
        stat(
            &slice_name(id).to_uppercase(),
            format!(
                "epoch {} · {} delivered to this window",
                context.epochs.get(id),
                context.delivered[index]
            ),
            Tone::Plain,
        )
    }));
    sections.push(section("SLICES", slice_rows));
    sections.push(section("SHAREABLE REPORT", vec![
        stat("CONTENTS", "Build facts, access mode, model check and backend states only. No logs, paths, messages or player data.", Tone::Plain),
        stat("LAST REPORT", if context.report_result.is_empty() { "not collected yet".to_owned() } else { context.report_result.clone() }, Tone::Plain),
    ]));
    let mut data = page_data(
        Page::Diagnostics,
        context,
        "Health details below stay local. Collect a report to share only the listed metadata.",
        String::new(),
        figures,
        sections,
    );
    data.action = if context.report_busy {
        "COLLECTING…"
    } else {
        "COLLECT REPORT"
    }
    .into();
    data.tertiary_action = "ABOUT".into();
    data.secondary_action = if matches!(context.models, ModelCheck::Checking) {
        "CHECKING MODELS…"
    } else {
        "RECHECK MODELS"
    }
    .into();
    data
}

const DISCLAIMER: &str = "Voidview is an unofficial fan-made tool. It is not affiliated with, endorsed by or sponsored by Digital Extremes or warframe.market. Warframe and related names are trademarks of Digital Extremes Ltd.";

pub fn about_page(context: &ViewContext) -> PageData {
    let about = &context.about;
    let mut rows = vec![
        stat("VERSION", about.version.clone(), Tone::Plain),
        stat("LICENSE", "GPL-3.0-only", Tone::Plain),
        stat("SOURCE", "https://github.com/xadips/voidview", Tone::Plain),
        stat("RENDERER", about.renderer.clone(), Tone::Plain),
        stat("SCALE FACTOR", format!("{:.2}", context.scale), Tone::Plain),
        stat("LOGS", about.logs_dir.clone(), Tone::Dim),
        stat("DATA", about.data_dir.clone(), Tone::Dim),
    ];
    if !about.session.is_empty() {
        rows.insert(2, stat("SESSION", about.session.clone(), Tone::Gold));
    }
    let mut data = page_data(
        Page::Diagnostics,
        context,
        "Voidview is a read-only Warframe companion.",
        String::new(),
        vec![],
        vec![
            section("APPLICATION", rows),
            section(
                "DISCLAIMER",
                vec![stat("UNOFFICIAL", DISCLAIMER, Tone::Plain)],
            ),
        ],
    );
    data.route = "about".into();
    data.title = "ABOUT".into();
    data.register = "".into();
    data.action = "BACK TO DIAGNOSTICS".into();
    data
}

pub fn page(page: Page, slices: &Slices, context: &ViewContext) -> PageData {
    match page {
        Page::Collection => page_data(
            Page::Collection,
            context,
            "",
            if slices.collection.total_entries > 0 {
                slices.collection.total_entries.to_string()
            } else {
                String::new()
            },
            vec![],
            vec![],
        ),
        Page::Foundry => page_data(Page::Foundry, context, "", String::new(), vec![], vec![]),
        Page::Rewards => rewards::page_rewards(slices, context),
        Page::Market => page_data(
            Page::Market,
            context,
            "",
            if slices.market.flagged > 0 {
                slices.market.flagged.to_string()
            } else {
                String::new()
            },
            vec![],
            vec![],
        ),
        Page::Rivens => page_rivens(slices, context),
        Page::Relics => page_relics(slices, context),
        Page::Timers => page_timers(slices, context),
        Page::Setup => page_setup(slices, context),
        Page::Diagnostics => page_diagnostics(slices, context),
    }
}

pub fn pages(slices: &Slices, context: &ViewContext) -> Vec<PageData> {
    Page::ALL
        .into_iter()
        .map(|candidate| page(candidate, slices, context))
        .collect()
}

#[cfg(test)]
mod tests;
