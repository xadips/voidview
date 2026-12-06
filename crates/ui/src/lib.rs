//! The Slint window over runtime slices.

slint::include_modules!();

pub mod app;
pub mod args;
pub mod backends;
mod collection;
pub mod help;
#[cfg(feature = "live-checks")]
pub mod livecheck;
mod market;
mod market_orders;
mod relic_browser;
pub mod renderer;
pub mod report;
mod selling;
pub mod shell;
pub mod snap;
mod startup;
mod storage;
pub mod view;
mod wheel;
#[cfg(windows)]
mod windows_update;
#[cfg(windows)]
mod windows_update_ui;

#[cfg(target_os = "linux")]
mod desktop;
