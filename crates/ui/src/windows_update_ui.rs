use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use slint::{ComponentHandle, Weak};

use crate::MainWindow;
use crate::windows_update::{AvailableUpdate, CheckError, Installation, feed_directory};
use crate::windows_update_signature::embedded_keys;

const FEED: Option<&str> = option_env!("VOIDVIEW_WINDOWS_UPDATE_FEED");

pub(super) struct UpdateWorker {
    worker: JoinHandle<Result<(), String>>,
    ready: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

impl UpdateWorker {
    pub(super) fn finish(self) -> Result<(), String> {
        let commit = self.ready.lock().ok().and_then(|mut slot| slot.take());
        if let Some(commit) = commit {
            commit.send(()).map_err(|error| error.to_string())?;
            self.worker
                .join()
                .map_err(|_| "Windows update worker stopped unexpectedly".to_owned())??;
        }
        Ok(())
    }
}

pub(super) fn start(ui: &MainWindow) -> Option<UpdateWorker> {
    let feed = FEED.filter(|feed| !feed.is_empty())?;
    let executable = std::env::current_exe().ok()?;
    let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let install = Installation::at(&executable, &local_app_data, env!("CARGO_PKG_VERSION")).ok()?;
    let (request, requests) = mpsc::sync_channel(1);
    let window = ui.as_weak();
    let ready = Arc::new(Mutex::new(None));
    let pending = Arc::clone(&ready);
    let worker = thread::Builder::new()
        .name("Windows updates".into())
        .spawn(move || {
            let mut available = check(&window, feed, &install);
            while requests.recv().is_ok() {
                if let Some(update) = available.take() {
                    display(&window, "Downloading the update…", "");
                    let (commit, consent) = mpsc::channel();
                    let ui = window.clone();
                    let queue = Arc::clone(&pending);
                    let consent = Mutex::new(consent);
                    let approved = Arc::new(AtomicBool::new(false));
                    let committed = Arc::clone(&approved);
                    let result = update.install(&install, move || {
                        let queue = Arc::clone(&queue);
                        let commit = commit.clone();
                        ui.upgrade_in_event_loop(move |_| {
                            if let Ok(mut pending) = queue.lock()
                                && slint::quit_event_loop().is_ok()
                            {
                                *pending = Some(commit);
                            }
                        })
                        .map_err(|_| "Windows update was cancelled".to_owned())?;
                        consent
                            .lock()
                            .map_err(|error| error.to_string())?
                            .recv_timeout(Duration::from_secs(60))
                            .map_err(|_| "Windows update was cancelled".to_owned())?;
                        committed.store(true, Ordering::Relaxed);
                        Ok(())
                    });
                    match result {
                        Ok(()) => return install.restart(&[]),
                        Err(error) if approved.load(Ordering::Relaxed) => return Err(error),
                        Err(error) => {
                            tracing::warn!(%error, "Windows update could not be installed");
                            display(
                                &window,
                                "The update could not be installed.",
                                "Check for updates",
                            );
                            // The callback owner is dropped when the shell closes. In that case
                            // there is no further request and teardown can collect the worker.
                        }
                    }
                } else {
                    available = check(&window, feed, &install);
                }
            }
            Ok(())
        });
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            tracing::warn!(%error, "Windows update worker could not start");
            ui.set_update_status("Update checking is unavailable.".into());
            return None;
        }
    };
    ui.on_update_action({
        let window = ui.as_weak();
        move || {
            if let Some(ui) = window.upgrade()
                && !ui.get_update_action_label().is_empty()
            {
                ui.set_update_action_label("".into());
                let _ = request.try_send(());
            }
        }
    });
    Some(UpdateWorker { worker, ready })
}

fn check(window: &Weak<MainWindow>, feed: &str, install: &Installation) -> Option<AvailableUpdate> {
    display(window, "Checking for updates…", "");
    match feed_directory(feed)
        .map_err(CheckError::from)
        .and_then(|directory| {
            AvailableUpdate::check_feed(directory, install, true, &embedded_keys())
        }) {
        Ok(Some(update)) => {
            display(
                window,
                format!("Version {} is available.", update.version()),
                "Update and restart",
            );
            Some(update)
        }
        Ok(None) => {
            display(window, "Voidview is up to date.", "Check for updates");
            None
        }
        Err(error) => {
            let status = match error {
                CheckError::Unverified(_) => "Update could not be verified.",
                CheckError::Failed(_) => "Could not check for updates.",
            };
            tracing::warn!(%error, "Windows update check failed");
            display(window, status, "Check for updates");
            None
        }
    }
}

fn display(window: &Weak<MainWindow>, status: impl Into<String>, action: &'static str) {
    let status = status.into();
    let _ = window.upgrade_in_event_loop(move |ui| {
        ui.set_update_status(status.into());
        ui.set_update_action_label(action.into());
    });
}
