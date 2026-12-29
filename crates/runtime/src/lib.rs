//! Runtime service for published slices, intents and workers.
//!
//! The core thread owns state and publishes immutable epoch-tagged slices. Subscribers receive
//! coalesced notifications and pull changed slices and intent outcomes. Workers use explicit
//! capabilities; a downgrade cancels and joins workers prohibited by the new policy before it
//! succeeds. SQLite has a single owner thread, and secrets never fall back to disk.

pub mod access;
pub mod arbitrations;
pub mod collection;
mod core;
pub mod crafting;
pub mod data;
pub mod fake;
mod hub;
mod intent;
pub mod kiosk_poller;
pub mod market;
pub mod mastery_helper;
pub mod mastery_prices;
mod model;
mod monitor;
pub mod overlay;
pub mod presentation;
pub mod relics;
pub mod reward_session;
pub mod rivens;
mod secrets;
pub mod selling;
pub mod slices;
mod store;
mod worker;
pub mod worldstate;

pub use access::{AccessMode, AccessPolicy};
pub use core::{Backends, Ctx, Event, Observation, Runtime};
pub use hub::{Changes, Epoch, SliceId, SliceUpdate, Slices, Snapshot, Subscription};
pub use intent::{Intent, IntentError, IntentId, Outcome, OverlayIntent, Secret};
pub use kiosk_poller::KioskSlice;
pub use model::{
    AcquisitionReport, AcquisitionStageHealth, BackendError, BackendHealth, BackendIssue,
    HealthSlice, HealthState, MemoryFix, MemoryFixKind, MemoryFixOption, RedactedCause,
};
pub use monitor::{
    FissureEra, KioskEvent, LogSource, LogStamp, MonitorBackend, MonitorGeneration,
    ObservationSink, PlayerKey, RelicPickerEvent, RewardEvent,
};
pub use reward_session::RewardSlice;
pub use runtime_api::{CompletedTrade, RelicPickerSpend};
pub use secrets::{FallbackSecrets, SecretBacking, SecretError, SecretStore, SessionStore};
pub use store::{StoreCallError, StoreClosed, StoreThread};
pub use worker::{CancelToken, Capability};
