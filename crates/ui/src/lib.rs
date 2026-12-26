//! The Slint window over runtime slices.

slint::include_modules!();

pub mod app;
pub mod args;
pub mod backends;
mod collection;
pub mod file_picker;
#[cfg(windows)]
pub mod fonts;
pub mod help;
#[cfg(feature = "live-checks")]
pub mod livecheck;
mod market;
mod market_orders;
mod present;
mod relic_browser;
pub mod renderer;
pub mod report;
mod selling;
pub mod shell;
mod startup;
mod storage;
#[cfg(test)]
mod test_support;
#[cfg(any(windows, target_os = "linux"))]
mod update;
#[cfg(any(windows, target_os = "linux"))]
mod update_platform;
#[cfg(any(windows, target_os = "linux"))]
mod update_ui;
pub mod view;
mod wheel;

#[cfg(target_os = "linux")]
mod desktop;
