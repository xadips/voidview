//! A bounded listener for a single verified process's Windows debug messages.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "The DBWIN protocol requires Win32 handles and a shared view"
)]
mod windows;
#[cfg(windows)]
pub use windows::Listener;
