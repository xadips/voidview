//! Runtime integration tests that can share a process.

pub mod access;
pub mod arbitrations;
pub mod changes_epochs;
pub mod collection;
pub mod contract;
pub mod crafting;
pub mod fake_session;
pub mod kiosk_poller;
pub mod overlay_worker;
pub mod reward_session;
pub mod slices;
pub mod worldstate;

#[path = "common/lock.rs"]
mod lock;
#[path = "common/probe.rs"]
mod probe;
#[path = "common/session.rs"]
mod session;
#[path = "common/setup.rs"]
mod setup;
#[path = "common/wait.rs"]
mod wait;

pub mod profiles;
