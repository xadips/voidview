//! Private account history exposed to the Data view.

use serde::{Deserialize, Serialize};

mod history_file;
pub mod merge;

pub use history_file::{HistoryFile, HistoryFileError, MAX_BYTES};
pub use merge::{History, ImportReport, MergeCounts};

/// Identifies how the current account data is owned.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProfileMode {
    #[default]
    Unmanaged,
    Waiting,
    Verifying,
    Live,
    Saved,
}

/// Public account status. IDs are local aliases and contain no account identifier.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileStatus {
    pub generation: u64,
    pub mode: ProfileMode,
    pub id: Option<u32>,
    pub available: Vec<u32>,
}

#[derive(Clone, Default)]
pub struct DataSlice {
    pub profile: ProfileStatus,
    pub balances: Vec<BalanceSample>,
    pub relics: Vec<RelicOpening>,
    pub trades: Vec<Trade>,
    pub loading: bool,
    /// Previously displayed account history retained only during profile verification.
    pub refresh_preview: bool,
    pub error: Option<String>,
    /// What the latest successful import did. Published before that intent is done.
    pub last_import: Option<LastImport>,
    /// Preview of the selected file. The parsed contents stay private to the runtime.
    pub preview: Option<LastImport>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LastImport {
    pub intent: IntentId,
    pub report: ImportReport,
}

/// One relic opened in a mission. The id is its private event key.
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RelicOpening {
    pub id: String,
    pub at: u64,
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct BalanceSample {
    pub at: u64,
    pub platinum: Option<u64>,
    pub credits: Option<u64>,
    pub endo: Option<u64>,
    pub ducats: Option<u64>,
    pub aya: Option<u64>,
    pub vitus: Option<u64>,
    pub trades_remaining: Option<u64>,
    /// Derived from the saved inventory for display; never observed, so never exported.
    #[serde(skip)]
    pub estimated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TradeKind {
    Sale,
    Purchase,
    Exchange,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    /// The private event key; empty until the trade is saved. Not part of the saved body.
    #[serde(skip)]
    pub id: String,
    pub at: u64,
    pub kind: TradeKind,
    pub item: String,
    pub quantity: u32,
    pub platinum: u64,
    pub partner: Option<String>,
    pub source: String,
    pub category: String,
}

impl Trade {
    /// Entered by the player, and so removable.
    pub fn is_manual(&self) -> bool {
        self.source.eq_ignore_ascii_case(MANUAL_SOURCE)
    }
}

const MANUAL_SOURCE: &str = "manual";

#[derive(Clone)]
pub enum DataIntent {
    /// Open a previously saved profile without accepting new account observations.
    SelectProfile(u32),
    /// Bind an action to the account generation displayed to the user.
    Scoped {
        generation: u64,
        action: Box<DataIntent>,
    },
    Refresh,
    /// Save a manual trade. Its id is assigned when it is saved.
    Record(Trade),
    /// Remove the manual trade with this id.
    RemoveManual(String),
    /// Merge an exported history into this profile. The result is `DataSlice::last_import`.
    ImportHistory(HistoryFile),
    PreviewHistory(std::path::PathBuf),
    ConfirmHistory(IntentId),
    CancelPreview(IntentId),
    ExportHistory {
        path: std::path::PathBuf,
        partners: bool,
    },
}

impl std::fmt::Debug for DataIntent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DataIntent::SelectProfile(id) => f.debug_tuple("SelectProfile").field(id).finish(),
            DataIntent::Scoped { generation, action } => f
                .debug_struct("Scoped")
                .field("generation", generation)
                .field("action", action)
                .finish(),
            DataIntent::Refresh => f.write_str("Refresh"),
            DataIntent::Record(trade) => f.debug_tuple("Record").field(trade).finish(),
            DataIntent::RemoveManual(_) => f.write_str("RemoveManual"),
            DataIntent::ImportHistory(file) => f.debug_tuple("ImportHistory").field(file).finish(),
            DataIntent::PreviewHistory(_) => f.write_str("PreviewHistory(<path>)"),
            DataIntent::ConfirmHistory(id) => f.debug_tuple("ConfirmHistory").field(id).finish(),
            DataIntent::CancelPreview(id) => f.debug_tuple("CancelPreview").field(id).finish(),
            DataIntent::ExportHistory { partners, .. } => f
                .debug_struct("ExportHistory")
                .field("partners", partners)
                .finish(),
        }
    }
}

impl std::fmt::Debug for RelicOpening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RelicOpening(<redacted>)")
    }
}

impl std::fmt::Debug for Trade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Trade(<redacted>)")
    }
}

impl std::fmt::Debug for DataSlice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataSlice")
            .field("balances", &self.balances.len())
            .field("relics", &self.relics.len())
            .field("trades", &self.trades.len())
            .field("loading", &self.loading)
            .field("error", &self.error)
            .field("last_import", &self.last_import)
            .finish()
    }
}

use crate::collection::InventoryBackend;
use crate::{BackendError, Capability, Ctx, IntentError, IntentId, Outcome, SliceUpdate};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct DataState {
    generation: u64,
    history_write_failed: bool,
    slice: DataSlice,
    preview_request: Option<IntentId>,
    preview_file: Option<(IntentId, HistoryFile)>,
}

#[derive(Debug)]
pub enum Event {
    Loaded(u64, Option<IntentId>, Box<Result<DataSlice, BackendError>>),
    Written(Option<IntentId>, Result<bool, BackendError>),
    Imported(IntentId, Result<ImportReport, BackendError>),
    Previewed(
        IntentId,
        Result<Box<(HistoryFile, ImportReport)>, BackendError>,
    ),
    Exported(IntentId, Result<(), BackendError>),
}

fn publish(state: &DataState, ctx: &mut Ctx<'_>) {
    ctx.publish(SliceUpdate::Data(Arc::new(state.slice.clone())));
}

pub(crate) fn withdraw(state: &mut DataState, ctx: &mut Ctx<'_>) {
    state.generation = state.generation.wrapping_add(1);
    state.history_write_failed = false;
    state.preview_request = None;
    state.preview_file = None;
    let profile = state.slice.profile.clone();
    state.slice = DataSlice::default();
    state.slice.profile = profile;
    publish(state, ctx);
}

/// The already displayed account history, with no pending actions or account identity.
pub(crate) struct RefreshPreview {
    balances: Vec<BalanceSample>,
    relics: Vec<RelicOpening>,
    trades: Vec<Trade>,
}

pub(crate) fn refresh_preview(state: &DataState) -> RefreshPreview {
    RefreshPreview {
        balances: state.slice.balances.clone(),
        relics: state.slice.relics.clone(),
        trades: state.slice.trades.clone(),
    }
}

pub(crate) fn restore_refresh_preview(
    state: &mut DataState,
    preview: RefreshPreview,
    ctx: &mut Ctx<'_>,
) {
    state.slice.balances = preview.balances;
    state.slice.relics = preview.relics;
    state.slice.trades = preview.trades;
    state.slice.refresh_preview = true;
    publish(state, ctx);
}

pub(crate) fn clear_refresh_preview(state: &mut DataState, ctx: &mut Ctx<'_>) {
    if state.slice.refresh_preview {
        withdraw(state, ctx);
    }
}

pub(crate) fn profile(state: &DataState) -> &ProfileStatus {
    &state.slice.profile
}

pub(crate) fn set_profile(state: &mut DataState, profile: ProfileStatus, ctx: &mut Ctx<'_>) {
    state.slice.profile = profile;
    publish(state, ctx);
}

pub(crate) fn profile_error(state: &mut DataState, message: &'static str, ctx: &mut Ctx<'_>) {
    state.slice.error = Some(message.into());
    publish(state, ctx);
}

const HISTORY_WRITE_FAILED: &str = "Some account history could not be saved.";

/// Record a lost automatic observation without exposing its contents.
pub(crate) fn report_write_failure(state: &mut DataState, ctx: &mut Ctx<'_>) {
    if ctx.policy().acquire_inventory {
        state.history_write_failed = true;
        state.slice.error = Some(HISTORY_WRITE_FAILED.into());
        publish(state, ctx);
    }
}

pub(crate) fn refresh(
    state: &mut DataState,
    backend: Arc<dyn InventoryBackend>,
    id: Option<IntentId>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    state.generation = state.generation.wrapping_add(1);
    let generation = state.generation;
    state.slice.loading = true;
    publish(state, ctx);
    match ctx.spawn(
        "data-load",
        Capability::ProcessMemory,
        id,
        crate::Event::Data(Event::Loaded(
            generation,
            id,
            Box::new(Err(BackendError::Refused("history worker failed"))),
        )),
        move |_| crate::Event::Data(Event::Loaded(generation, id, Box::new(backend.load_data()))),
    ) {
        Ok(()) => Outcome::Accepted,
        Err(error) => {
            state.slice.loading = false;
            state.slice.error = Some(if state.history_write_failed {
                HISTORY_WRITE_FAILED.into()
            } else {
                "Account history could not be loaded.".into()
            });
            publish(state, ctx);
            Outcome::Failed(error)
        }
    }
}

/// From 2000 on, with room for a clock that is wrong but not absurd.
fn valid_time(at: u64) -> bool {
    (946_684_800..=20_000_000_000).contains(&at)
}

fn valid_trade(trade: &Trade) -> bool {
    fn text(s: &str, max: usize) -> bool {
        !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
    }
    valid_time(trade.at)
        && (1..=1_000_000).contains(&trade.quantity)
        && trade.platinum <= 1_000_000_000
        && match trade.kind {
            TradeKind::Exchange => trade.platinum == 0,
            TradeKind::Sale | TradeKind::Purchase => trade.platinum > 0,
        }
        && text(&trade.item, 256)
        && text(&trade.category, 80)
        && text(&trade.source, 80)
        && trade.partner.as_ref().is_none_or(|s| text(s, 80))
}

pub(crate) fn handle(
    state: &mut DataState,
    backend: Arc<dyn InventoryBackend>,
    id: IntentId,
    intent: DataIntent,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if !ctx.policy().acquire_inventory {
        return Outcome::Failed(IntentError::Denied("account history requires Full access"));
    }
    match intent {
        DataIntent::SelectProfile(_) | DataIntent::Scoped { .. } => {
            Outcome::Failed(IntentError::Denied("account profiles are unavailable"))
        }
        DataIntent::Refresh => {
            state.history_write_failed = false;
            state.slice.error = None;
            refresh(state, backend, Some(id), ctx)
        }
        DataIntent::Record(mut trade) => {
            trade.item = trade.item.trim().to_owned();
            trade.category = trade.category.trim().to_owned();
            trade.partner = trade
                .partner
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            trade.source = MANUAL_SOURCE.into();
            trade.id.clear();
            record_trade(backend, trade, Some(id), ctx)
        }
        DataIntent::RemoveManual(trade) => {
            if !merge::is_manual_id(&trade) {
                return Outcome::Failed(IntentError::Backend(BackendError::Refused(
                    "only manual trades can be removed",
                )));
            }
            write(backend, Some(id), ctx, move |backend| {
                backend.remove_manual_trade(trade)
            })
        }
        DataIntent::PreviewHistory(path) => preview_file(state, backend, id, path, ctx),
        DataIntent::ConfirmHistory(preview_id) => {
            if state.preview_request != Some(preview_id) {
                return Outcome::Failed(IntentError::Cancelled);
            }
            let Some((file_id, file)) = state.preview_file.take() else {
                return Outcome::Failed(IntentError::Cancelled);
            };
            if file_id != preview_id {
                return Outcome::Failed(IntentError::Cancelled);
            }
            state.preview_request = None;
            state.slice.preview = None;
            publish(state, ctx);
            import_file(backend, file, id, ctx)
        }
        DataIntent::CancelPreview(preview_id) => {
            if state.preview_request == Some(preview_id) {
                state.preview_request = None;
                state.preview_file = None;
                state.slice.preview = None;
                publish(state, ctx);
            }
            Outcome::Done
        }
        DataIntent::ExportHistory { path, partners } => match ctx.spawn(
            "data-export",
            Capability::ProcessMemory,
            Some(id),
            crate::Event::Data(Event::Exported(
                id,
                Err(BackendError::Refused("history export worker failed")),
            )),
            move |cancel| {
                crate::Event::Data(Event::Exported(
                    id,
                    backend.export_history(path, partners, cancel),
                ))
            },
        ) {
            Ok(()) => Outcome::Accepted,
            Err(error) => Outcome::Failed(error),
        },
        DataIntent::ImportHistory(file) => import_file(backend, file, id, ctx),
    }
}
fn preview_file(
    state: &mut DataState,
    backend: Arc<dyn InventoryBackend>,
    id: IntentId,
    path: std::path::PathBuf,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    state.preview_request = Some(id);
    state.preview_file = None;
    state.slice.preview = None;
    publish(state, ctx);
    match ctx.spawn(
        "data-preview",
        Capability::ProcessMemory,
        Some(id),
        crate::Event::Data(Event::Previewed(
            id,
            Err(BackendError::Refused("history preview worker failed")),
        )),
        move |_| {
            crate::Event::Data(Event::Previewed(
                id,
                backend.preview_history(path).map(Box::new),
            ))
        },
    ) {
        Ok(()) => Outcome::Accepted,
        Err(error) => {
            state.preview_request = None;
            Outcome::Failed(error)
        }
    }
}
fn import_file(
    backend: Arc<dyn InventoryBackend>,
    file: HistoryFile,
    id: IntentId,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    match ctx.spawn(
        "data-import",
        Capability::ProcessMemory,
        Some(id),
        crate::Event::Data(Event::Imported(
            id,
            Err(BackendError::Refused("history worker failed")),
        )),
        move |_| {
            crate::Event::Data(Event::Imported(
                id,
                backend.import_history(file.into_history()),
            ))
        },
    ) {
        Ok(()) => Outcome::Accepted,
        Err(error) => Outcome::Failed(error),
    }
}
fn write(
    backend: Arc<dyn InventoryBackend>,
    id: Option<IntentId>,
    ctx: &mut Ctx<'_>,
    job: impl FnOnce(&dyn InventoryBackend) -> Result<bool, BackendError> + Send + 'static,
) -> Outcome {
    match ctx.spawn(
        "data-write",
        Capability::ProcessMemory,
        id,
        crate::Event::Data(Event::Written(
            id,
            Err(BackendError::Refused("history worker failed")),
        )),
        move |_| crate::Event::Data(Event::Written(id, job(&*backend))),
    ) {
        Ok(()) => Outcome::Accepted,
        Err(error) => Outcome::Failed(error),
    }
}

/// Record a normalized trade once: under the event key it carries, or as a new manual entry.
pub(crate) fn record_trade(
    backend: Arc<dyn InventoryBackend>,
    trade: Trade,
    id: Option<IntentId>,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if !ctx.policy().acquire_inventory || !valid_trade(&trade) {
        return Outcome::Failed(IntentError::Backend(BackendError::Refused(
            "invalid trade details",
        )));
    }
    write(backend, id, ctx, move |backend| {
        backend.record_data_trade(trade)
    })
}

/// Record a locally confirmed relic opening once for its event key.
pub(crate) fn record_relic(
    backend: Arc<dyn InventoryBackend>,
    opening: RelicOpening,
    ctx: &mut Ctx<'_>,
) -> Outcome {
    if !ctx.policy().acquire_inventory || !valid_time(opening.at) {
        return Outcome::Failed(IntentError::Backend(BackendError::Refused(
            "invalid opening",
        )));
    }
    write(backend, None, ctx, move |backend| {
        backend.record_data_relic(opening)
    })
}
pub(crate) fn on_event(
    state: &mut DataState,
    backend: Arc<dyn InventoryBackend>,
    event: Event,
    ctx: &mut Ctx<'_>,
) {
    match event {
        Event::Loaded(generation, id, result) => {
            let result = *result;
            if generation == state.generation && ctx.policy().acquire_inventory {
                match &result {
                    Ok(slice) => {
                        let profile = state.slice.profile.clone();
                        let last_import = state.slice.last_import;
                        let preview = state.slice.preview;
                        state.slice = slice.clone();
                        state.slice.profile = profile;
                        state.slice.last_import = last_import;
                        state.slice.preview = preview;
                        if state.history_write_failed {
                            state.slice.error = Some(HISTORY_WRITE_FAILED.into());
                        }
                    }
                    Err(error) => {
                        state.slice.loading = false;
                        state.slice.error = Some(if state.history_write_failed {
                            HISTORY_WRITE_FAILED.into()
                        } else {
                            error.to_string()
                        });
                    }
                }
                publish(state, ctx);
            }
            if let Some(id) = id {
                let outcome = if generation != state.generation {
                    Outcome::Failed(IntentError::Cancelled)
                } else {
                    result.map_or_else(|e| Outcome::Failed(e.into()), |_| Outcome::Done)
                };
                ctx.complete(id, outcome);
            }
        }
        Event::Written(id, result) => match result {
            Ok(true) if ctx.policy().acquire_inventory => {
                if let Some(id) = id {
                    ctx.complete(id, Outcome::Done);
                }
                let _ = refresh(state, backend, None, ctx);
            }
            Ok(false) => {
                if let Some(id) = id {
                    ctx.complete(
                        id,
                        Outcome::Failed(IntentError::Backend(BackendError::Refused(
                            "duplicate or missing entry",
                        ))),
                    );
                }
            }
            Err(error) => {
                if let Some(id) = id {
                    ctx.complete(id, Outcome::Failed(error.into()));
                } else {
                    report_write_failure(state, ctx);
                }
            }
            Ok(true) => {}
        },
        Event::Previewed(id, result) => {
            if state.preview_request != Some(id) || !ctx.policy().acquire_inventory {
                ctx.complete(id, Outcome::Failed(IntentError::Cancelled));
                return;
            }
            match result {
                Ok(preview) => {
                    let (file, report) = *preview;
                    state.preview_file = Some((id, file));
                    state.slice.preview = Some(LastImport { intent: id, report });
                    publish(state, ctx);
                    ctx.complete(id, Outcome::Done);
                }
                Err(error) => {
                    state.preview_request = None;
                    ctx.complete(id, Outcome::Failed(error.into()));
                }
            }
        }
        Event::Exported(id, result) => {
            ctx.complete(
                id,
                result.map_or_else(|error| Outcome::Failed(error.into()), |()| Outcome::Done),
            );
        }
        Event::Imported(id, Ok(report)) => {
            if ctx.policy().acquire_inventory {
                state.slice.last_import = Some(LastImport { intent: id, report });
                publish(state, ctx);
                ctx.complete(id, Outcome::Done);
                let _ = refresh(state, backend, None, ctx);
            }
        }
        Event::Imported(id, Err(error)) => ctx.complete(id, Outcome::Failed(error.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_trade_validation_and_debug_are_private() {
        let mut trade = Trade {
            id: String::new(),
            at: 1_700_000_000,
            kind: TradeKind::Sale,
            item: "Example".into(),
            quantity: 1,
            platinum: 10,
            partner: Some("private-name".into()),
            source: "manual".into(),
            category: "Item".into(),
        };
        assert!(valid_trade(&trade));
        assert!(!format!("{trade:?}").contains("private-name"));
        assert!(
            !format!(
                "{:?}",
                DataSlice {
                    trades: vec![trade.clone()],
                    ..Default::default()
                }
            )
            .contains("private-name")
        );
        trade.platinum = 0;
        assert!(!valid_trade(&trade));
        trade.kind = TradeKind::Exchange;
        assert!(valid_trade(&trade));
        trade.platinum = 1;
        assert!(!valid_trade(&trade));
        trade.kind = TradeKind::Sale;
        trade.quantity = 1_000_001;
        assert!(!valid_trade(&trade));
    }
}
