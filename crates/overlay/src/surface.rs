//! Platform overlay surfaces, owned by the overlay thread and woken from other threads through
//! [`OverlaySurface::waker`].

use std::sync::Arc;
use std::time::Duration;

use capture::{BufferSize, LogicalRect, Scale120};
use thiserror::Error;

use crate::draw::{Damage, DrawList};
use crate::message::Wake;
use crate::placement::surface_buffer_size;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceKind {
    LayerShell,
    X11,
    Gamescope,
    Win32,
    Fake,
}

/// Output and logical area the surface should cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceTarget {
    pub output: String,
    /// The area in global compositor logical coordinates.
    pub logical: LogicalRect,
}

/// Configured output geometry and buffer scale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceConfig {
    pub output: String,
    /// The surface area in global logical coordinates.
    pub logical: LogicalRect,
    /// The buffer scale in 1/120 units.
    pub scale: Scale120,
}

impl SurfaceConfig {
    /// The buffer size every [`DrawList`] presented to this surface must have
    /// ([`surface_buffer_size`] of `logical` and `scale`).
    pub fn buffer_size(&self) -> BufferSize {
        surface_buffer_size(self.logical, self.scale)
    }
}

/// Events returned by [`OverlaySurface::wait`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceEvent {
    /// Surface geometry or scale changed; one frame may be presented.
    ///
    /// [`present`]: OverlaySurface::present
    Configured(SurfaceConfig),
    /// The previous frame was consumed; another frame may be presented.
    ///
    /// [`present`]: OverlaySurface::present
    FrameReady,
    /// The surface closed. `present` fails and `config` stays `None` until remapped; `wait` still
    /// blocks for wakes or events so an idle overlay thread can continue waiting.
    ///
    /// [`present`]: OverlaySurface::present
    /// [`config`]: OverlaySurface::config
    /// [`wait`]: OverlaySurface::wait
    Closed,
    /// The output disappeared; remap to another target.
    OutputGone,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum SurfaceError {
    /// The host requested cancellation while the surface was waiting for the compositor.
    #[error("the surface operation was cancelled")]
    Cancelled,
    /// The compositor exceeded the bounded registry work or output limit.
    #[error("the compositor exceeded the registry limit")]
    RegistryLimit,
    #[error("the surface is not ready for a frame (wait for Configured or FrameReady)")]
    NotReady,
    #[error("the surface is not mapped")]
    NotMapped,
    #[error("draw list is {got:?} but the surface needs {expected:?}")]
    SizeMismatch {
        expected: BufferSize,
        got: BufferSize,
    },
    #[error("the surface was closed")]
    Closed,
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    Backend(String),
}

/// One-thread platform surface. `map` starts a fresh sequence; wait for `Configured`, then present
/// a correctly sized frame only after each `Configured` or `FrameReady` event. Frame callbacks
/// pace animation (fixed timers flicker on variable-refresh displays). After `Closed`, `config`
/// stays `None` and `present` fails until remapping, while `wait` continues to block for wakes.
/// `unmap` is idempotent, including after close.
pub trait OverlaySurface {
    fn kind(&self) -> SurfaceKind;

    /// Starts or restarts the map sequence for `target`.
    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError>;

    /// Hides the surface and drops its configuration.
    fn unmap(&mut self);

    /// Current configuration, or `None` before configuration and after unmap or close.
    fn config(&self) -> Option<&SurfaceConfig>;

    /// A handle that wakes a blocked [`wait`](Self::wait) from any thread.
    fn waker(&self) -> Arc<dyn Wake>;

    /// Pumps platform events for at most `timeout` and returns those that arrived, oldest first
    /// (empty on timeout). Returns early when an event is already pending, arrives, or the waker
    /// fires (a wake that happened before the call is not lost).
    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError>;

    /// Draws `list` and makes it visible. `damage` is [`DrawList::damage`] against the list
    /// previously presented on this mapping (or [`Damage::Full`] after a map or configure);
    /// [`Damage::None`] means nothing changed and the surface may skip the commit.
    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError>;
}
