//! Linux desktop integration, isolated from the window's event loop.

pub mod autostart;
pub mod instance;
pub mod services;
pub mod tray;
pub(crate) mod trusted_path;

/// A bounded FIFO shared by the instance listener, tray, and shortcut portal.
pub type ActionSender = tokio::sync::mpsc::Sender<instance::Action>;
pub type ActionReceiver = tokio::sync::mpsc::Receiver<instance::Action>;

pub fn action_channel(capacity: usize) -> (ActionSender, ActionReceiver) {
    tokio::sync::mpsc::channel(capacity)
}
