//! Windows desktop notifications with a per-user Voidview app identity.
use std::sync::mpsc::{self, SyncSender, TrySendError};

const APP_ID: &str = "io.github.xadips.voidview";
const QUEUE_LIMIT: usize = 16;

pub struct Notifications(SyncSender<super::notification_payload::Payload>);

impl Notifications {
    /// Queue a notification without holding up the user interface.
    pub fn send(&self, message: &str) {
        match super::notification_payload::dispatch(&self.0, message) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => tracing::warn!("Windows notification queue is full"),
            Err(TrySendError::Disconnected(_)) => {
                tracing::warn!("Windows notifications are unavailable");
            }
        }
    }
}

/// Start the notification worker. OS errors are recorded without message contents.
pub fn start() -> Notifications {
    let (sender, receiver) =
        mpsc::sync_channel::<super::notification_payload::Payload>(QUEUE_LIMIT);
    let result = std::thread::Builder::new()
        .name("windows-notifications".into())
        .spawn(move || {
            let mut registered = false;
            for payload in receiver {
                if !registered {
                    if let Err(error) = register() {
                        tracing::warn!(
                            os_code = error.code().0,
                            "Windows notification registration failed"
                        );
                        continue;
                    }
                    registered = true;
                }
                let result = tauri_winrt_notification::Toast::new(APP_ID)
                    .title("Voidview")
                    .text1(payload.text())
                    .show();
                match result {
                    Ok(()) if payload == super::notification_payload::Payload::Test => {
                        tracing::info!("Windows accepted the test notification for submission");
                    }
                    Ok(()) => {}
                    Err(tauri_winrt_notification::Error::Os(error)) => {
                        tracing::warn!(
                            os_code = error.code().0,
                            "Windows notification delivery failed"
                        );
                    }
                    Err(tauri_winrt_notification::Error::Io(error)) => {
                        if let Some(code) = error.raw_os_error() {
                            tracing::warn!(os_code = code, "Windows notification delivery failed");
                        } else {
                            tracing::warn!("Windows notification delivery failed");
                        }
                    }
                }
            }
        });
    if result.is_err() {
        tracing::warn!("Windows notification worker could not start");
    }
    Notifications(sender)
}

fn register() -> windows_registry::Result<()> {
    let key = windows_registry::CURRENT_USER
        .create(format!(r"SOFTWARE\Classes\AppUserModelId\{APP_ID}"))?;
    key.set_string("DisplayName", "Voidview")
}
