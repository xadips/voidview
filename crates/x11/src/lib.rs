//! X11 game-window discovery, capture and overlay on Linux.

#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

mod auth;
mod connection;
mod discovery;
mod grab;
mod surface;

pub use discovery::{WindowIdentity, X11Source, identity};
pub use grab::X11Capture;
pub use surface::X11Surface;
