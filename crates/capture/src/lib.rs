//! Game-window capture backends and FrameGeometry.
//!
//! This crate holds the contract only: the geometry types, the backend and window-discovery
//! traits, pixel layouts and a scripted fake. Platform backends live in their own crates.

pub mod backend;
pub mod discovery;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod format;
pub mod frame;
pub mod geometry;
pub mod matching;

pub use backend::{BackendKind, CaptureBackend, CaptureError, CaptureStatus};
pub use discovery::{GameWindow, GameWindowSource, WindowHandle};
#[cfg(any(test, feature = "test-support"))]
pub use fake::{FakeBackend, FakeCounters, FakeWindowSource};
pub use format::PixelLayout;
pub use frame::{Frame, FrameError};
pub use geometry::{
    BufferRect, BufferSize, FrameGeometry, GeometryError, LogicalRect, OutputInfo, Scale120,
    SourceKind, Transform,
};
pub use matching::{AppIdMatch, Criteria, Found};
