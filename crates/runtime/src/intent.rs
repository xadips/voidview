//! What consumers ask the runtime to do, and how each request ended.

use thiserror::Error;

use crate::access::AccessIntent;
use crate::collection::CollectionIntent;
use crate::data::DataIntent;
use crate::market::MarketIntent;
use crate::model::BackendError;
use crate::rivens::RivensIntent;
use crate::selling::SellingIntent;
use crate::worldstate::WorldstateIntent;

pub use secret::Secret;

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
    /// A mutation bound to the account generations displayed when it was requested.
    ScopedMarket {
        profile_generation: u64,
        account_generation: u64,
        action: MarketIntent,
    },
    Selling(SellingIntent),
    Data(DataIntent),
    Worldstate(WorldstateIntent),
    Rivens(RivensIntent),
    Overlay(OverlayIntent),
    CollectReport,
}

macro_rules! intent_from {
    ($($ty:ident => $variant:ident),+ $(,)?) => {
        $(
            impl From<$ty> for Intent {
                fn from(intent: $ty) -> Self {
                    Self::$variant(intent)
                }
            }
        )+
    };
}

intent_from! {
    AccessIntent => Access,
    CollectionIntent => Collection,
    SellingIntent => Selling,
    DataIntent => Data,
    MarketIntent => Market,
    WorldstateIntent => Worldstate,
    RivensIntent => Rivens,
    OverlayIntent => Overlay,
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
