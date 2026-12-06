//! What consumers ask the runtime to do, and how each request ended.

use std::fmt;

use thiserror::Error;

use crate::access::AccessIntent;
use crate::collection::CollectionIntent;
use crate::market::MarketIntent;
use crate::model::BackendError;
use crate::rivens::RivensIntent;
use crate::selling::SellingIntent;
use crate::worldstate::WorldstateIntent;

/// Identifies one dispatched intent; unique for the runtime's lifetime.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct IntentId(pub(crate) u64);

impl IntentId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Every request a consumer can make. Reads are not intents: they are slices.
#[derive(Debug)]
pub enum Intent {
    Access(AccessIntent),
    Collection(CollectionIntent),
    Market(MarketIntent),
    Selling(SellingIntent),
    Worldstate(WorldstateIntent),
    Rivens(RivensIntent),
    Overlay(OverlayIntent),
    CollectReport,
}

impl From<AccessIntent> for Intent {
    fn from(intent: AccessIntent) -> Self {
        Self::Access(intent)
    }
}

impl From<CollectionIntent> for Intent {
    fn from(intent: CollectionIntent) -> Self {
        Self::Collection(intent)
    }
}

impl From<SellingIntent> for Intent {
    fn from(intent: SellingIntent) -> Self {
        Self::Selling(intent)
    }
}

impl From<MarketIntent> for Intent {
    fn from(intent: MarketIntent) -> Self {
        Self::Market(intent)
    }
}

impl From<WorldstateIntent> for Intent {
    fn from(intent: WorldstateIntent) -> Self {
        Self::Worldstate(intent)
    }
}

impl From<RivensIntent> for Intent {
    fn from(intent: RivensIntent) -> Self {
        Self::Rivens(intent)
    }
}

impl From<OverlayIntent> for Intent {
    fn from(intent: OverlayIntent) -> Self {
        Self::Overlay(intent)
    }
}

/// Controls the runtime-owned overlay host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverlayIntent {
    /// Start the host to follow published reward and kiosk state.
    Start,
    /// Start the host if needed and request the current resolved reward again.
    /// A successful outcome confirms startup, not a compositor presentation.
    PreviewReward,
    /// Scan the already-open Riven screen with the current overlay host.
    ScanScreen,
}

/// How an intent ended. `Accepted` is followed by `Done` or `Failed` for the same id.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Accepted,
    Done,
    Failed(IntentError),
}

impl Outcome {
    pub fn is_final(&self) -> bool {
        !matches!(self, Self::Accepted)
    }
}

/// Why an intent failed. Carries no credentials and no account identifiers.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum IntentError {
    #[error("not implemented yet")]
    NotImplemented {},
    #[error("not allowed in the current access mode: {0}")]
    Denied(&'static str),
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error("stopped before it finished")]
    Cancelled,
    #[error("a worker thread failed unexpectedly")]
    WorkerPanicked,
    #[error("the runtime failed unexpectedly")]
    CorePanicked,
    #[error("could not start a worker thread")]
    Spawn,
    #[error("the runtime has shut down")]
    Shutdown,
}

/// A credential or personal value (password, token, email). Zeroed on drop; never printed.
#[derive(Clone)]
pub struct Secret(secret::Secret);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(secret::Secret::new(value))
    }

    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}
