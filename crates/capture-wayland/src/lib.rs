//! Wayland toplevel capture through `ext-image-copy-capture`, with monitor capture as fallback.

#![cfg(target_os = "linux")]

mod backend;
pub mod hypr;
mod hyprland_protocol;
mod placement;
mod source;
pub mod sway;
mod wl;
pub mod wl_util;

pub use backend::{CaptureTiming, ImageCopyCapture, Options, SourcePreference};
pub use hypr::{DirectScanout, HyprClient, HyprMonitor, HyprlandIpc};
pub use placement::{HyprlandPlacement, Placement, ToplevelRef, WindowPlacement};
pub use source::{FIND_BUDGET, WaylandWindowSource};
