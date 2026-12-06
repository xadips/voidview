//! The overlay on Wayland: a wlr-layer-shell surface that implements
//! [`overlay::OverlaySurface`] on its own connection (never through winit).
//!
//! - [`LayerShellSurface`] maps a click-through, never-focused surface on the overlay layer of one
//!   named output, draws [`overlay::DrawList`]s into double-buffered `wl_shm` buffers (only the
//!   damaged rows are copied), scales through `wp_fractional_scale_v1` and `wp_viewporter` (or
//!   the integer buffer scale), and paces frames by `wl_surface.frame` callbacks.
//!
//! Linux only; on other targets the crate is empty.

#![cfg(target_os = "linux")]

mod shm;
mod state;
mod surface;
mod waker;

pub use surface::{Capabilities, LayerShellSurface, NAMESPACE, OutputInfo};

#[cfg(target_os = "linux")]
use capture_wayland::wl_util::poll_input_with as shared_poll;
