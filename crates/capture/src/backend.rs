//! The capture backend contract.

use std::time::Duration;

use thiserror::Error;

use crate::discovery::GameWindow;
use crate::frame::Frame;
use crate::geometry::{BufferSize, GeometryError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendKind {
    ExtImageCopyCapture,
    X11Shm,
    Portal,
    Gamescope,
    Dxgi,
    WindowsGraphicsCapture,
    Fake,
}

impl BackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExtImageCopyCapture => "ext-image-copy-capture",
            Self::X11Shm => "x11-shm",
            Self::Portal => "portal",
            Self::Gamescope => "gamescope",
            Self::Dxgi => "dxgi",
            Self::WindowsGraphicsCapture => "windows-graphics-capture",
            Self::Fake => "fake",
        }
    }
}

/// Messages carry no window titles (beyond the matched app id), paths or user data.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CaptureError {
    #[error("no game window found")]
    NoGameWindow,
    /// The compositor lacks a protocol the backend needs.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    #[error("permission denied: {0}")]
    PermissionDenied(&'static str),
    /// The window closed or the session stopped.
    #[error("capture source lost")]
    SourceLost,
    /// The constraints changed mid-frame; `buffer` is the new size and the caller retries once.
    #[error("capture buffer resized to {}x{}", .buffer.width, .buffer.height)]
    Resized { buffer: BufferSize },
    /// The frame disagrees with the window description it was captured for: the placement is
    /// stale (the window moved, resized or changed monitor or scale since it was found). The
    /// session stays usable; the caller finds the window again and retries once.
    #[error("frame does not match the window: {0}")]
    GeometryMismatch(GeometryError),
    #[error("capture timed out")]
    Timeout,
    #[error("capture backend failed: {0}")]
    Backend(String),
}

/// Health of a backend, mapped to a health row by the runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureStatus {
    Available,
    Degraded(String),
    Unavailable(String),
}

/// A source of frames of the game's window, owned by one capture worker thread.
///
/// A capture worker owns this backend. Sessions are reused across bursts only until
/// [`release`](Self::release), which must be called when a burst ends because capture blocks
/// direct scanout. Resizes are retried once. Geometry mismatches require a fresh [`GameWindow`]
/// and are not session failures; source loss starts a fresh session.
pub trait CaptureBackend: Send {
    fn kind(&self) -> BackendKind;

    fn status(&self) -> CaptureStatus;

    /// One frame of `window`, waiting at most `timeout`.
    fn capture(&mut self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError>;

    fn release(&mut self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_names_are_stable() {
        assert_eq!(
            BackendKind::ExtImageCopyCapture.as_str(),
            "ext-image-copy-capture"
        );
        assert_eq!(BackendKind::X11Shm.as_str(), "x11-shm");
        assert_eq!(BackendKind::Portal.as_str(), "portal");
        assert_eq!(BackendKind::Gamescope.as_str(), "gamescope");
        assert_eq!(BackendKind::Dxgi.as_str(), "dxgi");
        assert_eq!(
            BackendKind::WindowsGraphicsCapture.as_str(),
            "windows-graphics-capture"
        );
        assert_eq!(BackendKind::Fake.as_str(), "fake");
    }

    #[test]
    fn error_messages_hold_no_user_data() {
        let resized = CaptureError::Resized {
            buffer: BufferSize::new(2560, 1440),
        };
        assert_eq!(resized.to_string(), "capture buffer resized to 2560x1440");
        assert_eq!(
            CaptureError::Unsupported("ext-image-copy-capture").to_string(),
            "unsupported: ext-image-copy-capture"
        );
        assert_eq!(
            CaptureError::NoGameWindow.to_string(),
            "no game window found"
        );
    }

    #[test]
    fn geometry_mismatch_holds_sizes_only() {
        let mismatch = CaptureError::GeometryMismatch(GeometryError::ScaleMismatch {
            expected: BufferSize::new(2560, 1440),
            got: BufferSize::new(1920, 1080),
        });
        let text = mismatch.to_string();
        assert!(
            text.starts_with("frame does not match the window: "),
            "{text}"
        );
        // Only numbers and fixed words: no title, app id, path or output name.
        assert!(
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || " :{},.".contains(c)),
            "{text}"
        );
        assert!(text.contains("2560") && text.contains("1080"), "{text}");
        for (error, expected) in [
            (
                GeometryError::Empty,
                "frame does not match the window: buffer or window is empty",
            ),
            (
                GeometryError::OutputMismatch,
                "frame does not match the window: an output source must cover exactly the output's logical rectangle",
            ),
        ] {
            assert_eq!(CaptureError::GeometryMismatch(error).to_string(), expected);
        }
    }

    #[test]
    fn trait_object_is_send() {
        fn assert_send<T: Send + ?Sized>() {}
        assert_send::<dyn CaptureBackend>();
        assert_send::<Box<dyn CaptureBackend>>();
    }
}
