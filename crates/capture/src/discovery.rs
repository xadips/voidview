//! Finding the game's window.

use crate::backend::CaptureError;
use crate::geometry::{LogicalRect, OutputInfo};

/// A backend-specific reference to a window.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WindowHandle {
    /// An `ext-foreign-toplevel-list` identifier, with the Hyprland client address it was
    /// joined to when known.
    ForeignToplevel {
        identifier: String,
        hyprland_address: Option<u64>,
    },
    X11 {
        window: u32,
    },
    Win32 {
        hwnd: u64,
    },
    /// One explicitly selected ScreenCast stream, local to this capture service.
    Portal {
        generation: u64,
    },
    Fake(u32),
}

/// The game's window as the compositor reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameWindow {
    pub handle: WindowHandle,
    pub app_id: String,
    pub title: String,
    pub pid: Option<u32>,
    pub logical_rect: LogicalRect,
    pub output: OutputInfo,
    pub fullscreen: bool,
}

/// Finds the game's window; owned by one thread.
pub trait GameWindowSource: Send {
    /// `Ok(None)` when the game has no window right now.
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_trait_object_is_send() {
        fn assert_send<T: Send + ?Sized>() {}
        assert_send::<dyn GameWindowSource>();
    }

    #[test]
    fn handles_compare_by_value() {
        let a = WindowHandle::ForeignToplevel {
            identifier: "abc".into(),
            hyprland_address: Some(0x55),
        };
        assert_eq!(a.clone(), a);
        assert_ne!(a, WindowHandle::X11 { window: 1 });
        assert_ne!(WindowHandle::Fake(1), WindowHandle::Fake(2));
    }
}
