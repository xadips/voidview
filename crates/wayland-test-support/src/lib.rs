//! Private helpers for Wayland integration tests.
#![cfg(target_os = "linux")]

pub mod ipc;
pub mod mock;
pub mod sway;
pub mod xdg_client;
