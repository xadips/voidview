//! Windows game-window discovery and capture.
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 window discovery is isolated here")]
mod discovery;
#[cfg(any(windows, test))]
mod validation;
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows Graphics Capture requires Win32 and COM"
)]
mod wgc;
#[cfg(any(windows, test))]
mod wgc_pixels;
#[cfg(windows)]
pub use discovery::{Win32WindowSource, foreground_game_window, inspect_game_window};
#[cfg(windows)]
pub use wgc::WindowsCapture;
