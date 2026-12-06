//! Slice payloads shared across modules, and the backend error type.

use thiserror::Error;
use warframe_acquisition::{
    AcquisitionError, AcquisitionFailure, AcquisitionStage, StageHealth, StageState,
};
use warframe_market::MarketError;

pub use runtime_api::{BackendHealth, HealthState};

/// One stage of an inventory read, as the acquisition crate reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct AcquisitionStageHealth {
    pub stage: &'static str,
    pub state: HealthState,
    pub message: String,
}

impl AcquisitionStageHealth {
    pub(crate) const GAME_DISCOVERY: &'static str = "game_discovery";
}

impl From<StageHealth> for AcquisitionStageHealth {
    fn from(value: StageHealth) -> Self {
        let stage = match value.stage() {
            AcquisitionStage::GameDiscovery => Self::GAME_DISCOVERY,
            AcquisitionStage::MemoryPermission => "memory_permission",
            AcquisitionStage::AuthorizationDiscovery => "authorization_discovery",
            AcquisitionStage::EndpointFetch => "endpoint_fetch",
            AcquisitionStage::SchemaValidation => "schema_validation",
        };
        Self {
            stage,
            state: stage_state(value.state()),
            message: value.diagnostic().to_string(),
        }
    }
}

fn stage_state(state: StageState) -> HealthState {
    match state {
        StageState::Ready => HealthState::Ready,
        StageState::Idle => HealthState::Idle,
        StageState::Degraded => HealthState::Degraded,
        StageState::Failed => HealthState::Failed,
    }
}

/// How a failed inventory read reads on the health page.
#[derive(Clone, Debug, PartialEq)]
pub struct AcquisitionReport {
    pub state: HealthState,
    pub message: String,
    pub stages: Vec<AcquisitionStageHealth>,
    cause: AcquisitionError,
}

impl From<&AcquisitionFailure> for AcquisitionReport {
    fn from(failure: &AcquisitionFailure) -> Self {
        let stages: Vec<_> = failure
            .health()
            .stages()
            .iter()
            .copied()
            .map(AcquisitionStageHealth::from)
            .collect();
        let state = match failure.error() {
            // Nothing to read yet; not a fault.
            AcquisitionError::GameNotRunning | AcquisitionError::LauncherRunning => {
                HealthState::Idle
            }
            _ => match stages.first().map(|stage| stage.state) {
                Some(HealthState::Degraded) => HealthState::Degraded,
                _ => HealthState::Failed,
            },
        };
        Self {
            state,
            message: failure.to_string(),
            stages,
            cause: failure.error(),
        }
    }
}

impl std::fmt::Display for AcquisitionReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AcquisitionReport {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// One row per backend, each written by the module that owns it through [`crate::Ctx::update_health`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HealthSlice {
    /// Failure of the runtime core thread.
    pub runtime: BackendHealth,
    pub game_running: bool,
    /// A successful process observation has arrived from the active monitor generation.
    pub game_presence_observed: bool,
    pub game_reader: BackendHealth,
    pub log_monitor: BackendHealth,
    pub capture: BackendHealth,
    /// Desktop selector availability and current session status, when supported.
    pub portal_capture: Option<BackendHealth>,
    /// Capture and recognition of reward screens, written only by the reward session module.
    pub rewards: BackendHealth,
    /// Capture and recognition of the Ducat Kiosk, written only by the kiosk poller module.
    pub kiosk: BackendHealth,
    pub catalog: BackendHealth,
    pub prices: BackendHealth,
    pub database: BackendHealth,
    pub market: BackendHealth,
    /// DE's Public Export (riven base values and weapon names), written by the rivens module.
    pub riven_export: BackendHealth,
    /// The community good-roll sheet, written by the rivens module.
    pub riven_sheet: BackendHealth,
    /// Whether the kernel lets this process read the game's memory, from the preflight. Separate
    /// from `game_reader`, which the collection worker overwrites once the game connects.
    pub memory_access: BackendHealth,
    /// How to repair `memory_access` while it is `Failed` (a refused open).
    pub memory_fix: Option<MemoryFix>,
    /// The stages of the last inventory read, empty when none has finished.
    pub acquisition_stages: Vec<AcquisitionStageHealth>,
}

impl HealthSlice {
    /// All backend health rows with CLI keys and UI labels.
    pub fn rows(&self) -> [(&'static str, &'static str, &BackendHealth); 13] {
        [
            ("runtime", "RUNTIME", &self.runtime),
            ("game_reader", "GAME READER", &self.game_reader),
            ("log_monitor", "LOG MONITOR", &self.log_monitor),
            ("capture", "CAPTURE", &self.capture),
            ("rewards", "REWARDS", &self.rewards),
            ("kiosk", "KIOSK", &self.kiosk),
            ("catalog", "CATALOGUE", &self.catalog),
            ("prices", "PRICES", &self.prices),
            ("database", "DATABASE", &self.database),
            ("market", "MARKET", &self.market),
            ("memory_access", "MEMORY ACCESS", &self.memory_access),
            ("riven_export", "RIVEN EXPORT", &self.riven_export),
            ("riven_sheet", "RIVEN SHEET", &self.riven_sheet),
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryFixKind {
    /// Launch the game through Steam, whose runtime container allows the read.
    LaunchThroughSteam,
    /// Lower `kernel.yama.ptrace_scope` through a sysctl drop-in that survives reboots.
    SysctlDropIn,
}

/// One way to make the game's memory readable, as text the UI shows as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFixOption {
    pub kind: MemoryFixKind,
    pub summary: String,
    /// Shell commands, one per entry; empty when the repair is not a command.
    pub commands: Vec<String>,
}

/// The repairs that apply to a failed `memory_access`, best first.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFix {
    /// The current `kernel.yama.ptrace_scope`, when it could be read.
    pub scope: Option<u8>,
    pub options: Vec<MemoryFixOption>,
    /// What lowering `ptrace_scope` costs; shown next to every sysctl option.
    pub trade_off: String,
}

/// A safe display message with an optional typed, redacted underlying cause.
#[derive(Clone)]
pub struct BackendIssue {
    message: String,
    cause: Option<std::sync::Arc<dyn std::error::Error + Send + Sync>>,
}

impl BackendIssue {
    pub fn with_source<E: std::error::Error + Send + Sync + 'static>(
        message: impl Into<String>,
        error: E,
    ) -> Self {
        Self {
            message: message.into(),
            cause: Some(std::sync::Arc::new(RedactedCause(error))),
        }
    }
}

/// Holds the original typed cause while preventing diagnostic chains from revealing its contents.
pub struct RedactedCause<E>(E);

impl<E> std::fmt::Debug for RedactedCause<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedactedCause(..)")
    }
}
impl<E> std::fmt::Display for RedactedCause<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("details redacted")
    }
}
impl<E: std::error::Error + 'static> std::error::Error for RedactedCause<E> {}

impl From<String> for BackendIssue {
    fn from(message: String) -> Self {
        Self {
            message,
            cause: None,
        }
    }
}
impl From<&str> for BackendIssue {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl std::fmt::Debug for BackendIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
impl std::fmt::Display for BackendIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
impl std::ops::Deref for BackendIssue {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}
impl PartialEq for BackendIssue {
    fn eq(&self, other: &Self) -> bool {
        self.message == other.message
    }
}
impl std::error::Error for BackendIssue {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_deref().map(|e| e as _)
    }
}

/// Why a backend call failed. Messages never contain credentials or account identifiers.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum BackendError {
    #[error("unavailable: {0}")]
    Unavailable(#[source] BackendIssue),
    #[error("local store: {0}")]
    Store(#[source] BackendIssue),
    #[error("{0}")]
    Market(
        #[from]
        #[source]
        MarketError,
    ),
    /// The inventory read failed; its stages go to the health slice.
    #[error("inventory read failed: {}", .0.message)]
    Acquisition(#[source] AcquisitionReport),
    /// No valid item catalogue is available.
    #[error("catalog: {0}")]
    Catalog(#[source] BackendIssue),
    #[error("cancelled")]
    Cancelled,
    /// A request the runtime declined before sending anything, with the reason to show.
    #[error("{0}")]
    Refused(&'static str),
}

impl From<AcquisitionFailure> for BackendError {
    fn from(failure: AcquisitionFailure) -> Self {
        Self::Acquisition(AcquisitionReport::from(&failure))
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use std::error::Error;

    #[test]
    fn typed_cause_chains_are_redacted_and_equality_uses_the_message() {
        let secret = "private-account-value";
        let cause = std::io::Error::other(secret);
        let error = BackendError::Store(BackendIssue::with_source("cannot save", cause));
        assert_eq!(error.to_string(), "local store: cannot save");
        assert_eq!(error, error.clone());
        let issue = error.source().expect("backend issue");
        let cause = issue.source().expect("retained typed cause");
        assert!(cause.is::<RedactedCause<std::io::Error>>());
        assert!(!format!("{cause:?} {cause}").contains(secret));
        assert!(cause.source().is_none());
    }

    #[test]
    fn acquisition_and_market_expose_safe_sources() {
        let error = BackendError::from(AcquisitionFailure::from_error(
            AcquisitionError::AuthorizationNotFound,
        ));
        assert!(error.source().and_then(Error::source).is_some());
        let market = BackendError::from(MarketError::Unauthorized);
        assert!(market.source().is_some());
    }
}
