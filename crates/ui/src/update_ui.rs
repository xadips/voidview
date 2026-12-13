//! The Settings update flow, shared by every platform that can update itself.

use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use platform::paths::Paths;
use slint::{ComponentHandle, Weak};

use crate::MainWindow;
use crate::update::{CheckError, UpdateResult};

/// Called by an installer once the download is verified: it closes the window and returns when
/// the app has shut down and the installation may be replaced.
pub(crate) type Ready = Box<dyn Fn() -> UpdateResult<()> + Send + Sync>;

/// One platform's installation, as the update flow sees it.
pub(crate) trait Platform: Send + Sync + 'static {
    type Update: Send + 'static;

    fn check(&self, feed: &str) -> Result<Option<Self::Update>, CheckError>;
    fn version(update: &Self::Update) -> String;
    /// If this installation cannot be replaced, open the trusted release download instead.
    fn download_url(&self, _update: &Self::Update) -> Option<String> {
        None
    }
    fn install(&self, update: Self::Update, ready: Ready) -> UpdateResult<()>;
    fn restart(&self) -> UpdateResult<()>;
    /// Whether an installer failure after the app closed can start the unchanged old version
    /// again with a notice, instead of ending the session.
    fn recovers(&self) -> bool {
        false
    }
    /// Starts the old version again after a failed installation. Only called when `recovers`.
    fn recover(&self) -> UpdateResult<()> {
        Err("the update could not be installed".into())
    }
}

/// Starts the updated app. Run it after the old process has released its single-instance lock.
pub(crate) struct Restart(Box<dyn FnOnce() -> UpdateResult<()> + Send>);

impl Restart {
    pub(crate) fn run(self) -> UpdateResult<()> {
        (self.0)()
    }
}

pub(crate) struct UpdateWorker {
    worker: JoinHandle<Result<Option<Restart>, String>>,
    ready: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

impl UpdateWorker {
    /// Lets an approved update proceed and waits for it. `Some` means the update installed and
    /// the app must be started again.
    pub(crate) fn finish(self) -> Result<Option<Restart>, String> {
        let commit = self.ready.lock().ok().and_then(|mut slot| slot.take());
        if let Some(commit) = commit {
            commit.send(()).map_err(|error| error.to_string())?;
            return self
                .worker
                .join()
                .map_err(|_| "update worker stopped unexpectedly".to_owned())?;
        }
        Ok(None)
    }
}

pub(crate) fn start<P: Platform>(
    ui: &MainWindow,
    platform: P,
    feed: &'static str,
    notice: Option<String>,
    paths: &Paths,
) -> Option<UpdateWorker> {
    let directory = paths.config.clone();
    ui.set_update_dismissed_version(load_dismissed(&directory).unwrap_or_default().into());
    ui.on_update_dismissed({
        let window = ui.as_weak();
        move || {
            if let Some(ui) = window.upgrade() {
                let version = ui.get_update_notice_version();
                if version.is_empty() {
                    return;
                }
                ui.set_update_dismissed_version(version.clone());
                if let Err(error) = save_dismissed(&directory, version.as_str()) {
                    tracing::warn!(%error, "could not save update notification dismissal");
                }
            }
        }
    });
    let (request, requests) = mpsc::sync_channel(1);
    let window = ui.as_weak();
    let ready = Arc::new(Mutex::new(None));
    let pending = Arc::clone(&ready);
    let platform = Arc::new(platform);
    let worker = thread::Builder::new().name("updates".into()).spawn({
        let platform = Arc::clone(&platform);
        move || {
            // After a failed installation the notice stays until the user asks for a check.
            let mut available = match notice {
                Some(notice) => {
                    display(&window, notice, "Check for updates", None);
                    None
                }
                None => check(&window, feed, &*platform),
            };
            while requests.recv().is_ok() {
                if let Some((update, download_url)) = available.take() {
                    if let Some(url) = download_url {
                        open_download(&window, P::version(&update), url.clone());
                        available = Some((update, Some(url)));
                        continue;
                    }
                    display(&window, "Downloading the update…", "", None);
                    let (commit, consent) = mpsc::channel();
                    let ui = window.clone();
                    let queue = Arc::clone(&pending);
                    let consent = Mutex::new(consent);
                    let approved = Arc::new(AtomicBool::new(false));
                    let committed = Arc::clone(&approved);
                    let ready: Ready = Box::new(move || {
                        let queue = Arc::clone(&queue);
                        let commit = commit.clone();
                        ui.upgrade_in_event_loop(move |_| {
                            if let Ok(mut pending) = queue.lock()
                                && slint::quit_event_loop().is_ok()
                            {
                                *pending = Some(commit);
                            }
                        })
                        .map_err(|_| "update was cancelled".to_owned())?;
                        consent
                            .lock()
                            .map_err(|error| error.to_string())?
                            .recv_timeout(Duration::from_secs(60))
                            .map_err(|_| "update was cancelled".to_owned())?;
                        committed.store(true, Ordering::Relaxed);
                        Ok(())
                    });
                    match platform.install(update, ready) {
                        Ok(()) => {
                            let platform = Arc::clone(&platform);
                            return Ok(Some(Restart(Box::new(move || platform.restart()))));
                        }
                        Err(error) if approved.load(Ordering::Relaxed) => {
                            if !platform.recovers() {
                                return Err(error);
                            }
                            tracing::error!(%error, "update could not be installed after the app closed");
                            let platform = Arc::clone(&platform);
                            return Ok(Some(Restart(Box::new(move || platform.recover()))));
                        }
                        Err(error) => {
                            tracing::warn!(%error, "update could not be installed");
                            display(
                                &window,
                                "The update could not be installed.",
                                "Check for updates",
                                None,
                            );
                            // The callback owner is dropped when the shell closes. In that case
                            // there is no further request and teardown can collect the worker.
                        }
                    }
                } else {
                    available = check(&window, feed, &*platform);
                }
            }
            Ok(None)
        }
    });
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            tracing::warn!(%error, "update worker could not start");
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

fn open_download(window: &Weak<MainWindow>, version: String, url: String) {
    let _ = window.upgrade_in_event_loop(move |ui| {
        let opened = ui.invoke_open_update_url(url.into());
        let status = if opened {
            format!("Version {version} is available.")
        } else {
            "Could not open the update download.".to_owned()
        };
        ui.set_update_status(status.into());
        ui.set_update_action_label("Download update".into());
    });
}

fn check<P: Platform>(
    window: &Weak<MainWindow>,
    feed: &str,
    platform: &P,
) -> Option<(P::Update, Option<String>)> {
    display(window, "Checking for updates…", "", Some(String::new()));
    match platform.check(feed) {
        Ok(Some(update)) => {
            let version = P::version(&update);
            let download_url = platform.download_url(&update);
            let action = if download_url.is_some() {
                "Download update"
            } else {
                "Update and restart"
            };
            display(
                window,
                format!("Version {version} is available."),
                action,
                Some(version),
            );
            Some((update, download_url))
        }
        Ok(None) => {
            display(
                window,
                "Voidview is up to date.",
                "Check for updates",
                Some(String::new()),
            );
            None
        }
        Err(error) => {
            let status = match error {
                CheckError::Unverified(_) => "Update could not be verified.",
                CheckError::Failed(_) | CheckError::Unreachable(_) => {
                    "Could not check for updates."
                }
            };
            tracing::warn!(%error, "update check failed");
            display(window, status, "Check for updates", Some(String::new()));
            None
        }
    }
}

const DISMISSED_FILE: &str = "update-dismissed-version";

fn load_dismissed(directory: &Path) -> Option<String> {
    let text = crate::storage::read_bounded_text(&directory.join(DISMISSED_FILE), 130)?;
    if text.len() > 129 {
        return None;
    }
    let version = text.strip_suffix('\n')?;
    (version.len() <= 128 && semver::Version::parse(version).is_ok()).then(|| version.to_owned())
}

fn save_dismissed(directory: &Path, version: &str) -> std::io::Result<()> {
    if version.len() > 128 || semver::Version::parse(version).is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid update version",
        ));
    }
    crate::shell::column_preferences::save_at(directory, DISMISSED_FILE, version)
}

fn display(
    window: &Weak<MainWindow>,
    status: impl Into<String>,
    action: &'static str,
    version: Option<String>,
) {
    let status = status.into();
    let _ = window.upgrade_in_event_loop(move |ui| {
        ui.set_update_status(status.into());
        ui.set_update_action_label(action.into());
        if let Some(version) = version {
            ui.set_update_notice_version(version.into());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissed_version_is_saved_and_invalid_data_is_ignored() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(load_dismissed(directory.path()), None);
        save_dismissed(directory.path(), "9.0.0").unwrap();
        assert_eq!(load_dismissed(directory.path()).as_deref(), Some("9.0.0"));
        save_dismissed(directory.path(), "9.1.0").unwrap();
        assert_eq!(load_dismissed(directory.path()).as_deref(), Some("9.1.0"));
        assert!(save_dismissed(directory.path(), "../bad").is_err());
        std::fs::write(directory.path().join(DISMISSED_FILE), "x".repeat(130)).unwrap();
        assert_eq!(load_dismissed(directory.path()), None);
        #[cfg(unix)]
        {
            std::fs::remove_file(directory.path().join(DISMISSED_FILE)).unwrap();
            let target = directory.path().join("target");
            std::fs::write(&target, "9.0.0\n").unwrap();
            std::os::unix::fs::symlink(target, directory.path().join(DISMISSED_FILE)).unwrap();
            assert_eq!(load_dismissed(directory.path()), None);
        }
    }
}
